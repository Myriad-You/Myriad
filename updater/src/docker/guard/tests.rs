use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, Uri};
use bytes::Bytes;
use serde_json::{Value, json};

use crate::config::SecretString;

use super::classify::{Decision, classify_request};
use super::config::{
    canonicalize_trusted_digest_ref, compiled_service_images, digest_reference_matches,
    ensure_host_policy_file, validate_guard_image_ref, validate_host_policy_path,
};
use super::forward::GenericMutationLease;
use super::self_update::{
    HandoffAttempt, SELF_UPDATE_TOKEN_HEADER, SelfUpdateRequestBody, ensure_no_business_update,
    finalize_or_fail_orphaned_pending_handoff, handle_self_update, handoff_attempt_from_inspect,
    helper_exit_code_from_inspect, persist_recovery_attempt, recovery_attempt_from_status,
    validate_self_update_tag,
};
use super::validate::{
    allowlisted_network_name, authorize_guard_network_attachment, managed_project_service,
    managed_project_service_for_logs, validate_container_create, validate_container_rename,
    validate_endpoint_settings, validate_image_pull,
};
use super::{
    GuardConfig, GuardState, MAX_CONCURRENT_LOG_READS, SELF_UPDATE_GATE, TRUSTED_GUARD_REPOSITORY,
    strip_api_version,
};

fn state() -> GuardState {
    state_with_visible_root(PathBuf::from("/host/compose"))
}

fn state_with_visible_root(visible_root: PathBuf) -> GuardState {
    GuardState {
        config: Arc::new(GuardConfig {
            listen: "127.0.0.1:2375".parse().unwrap(),
            socket_path: "/var/run/docker.sock".into(),
            project: "myriad".into(),
            compose_network: "myriad-net".into(),
            admin_network: "myriad-admin-net".into(),
            guard_network: "myriad-docker-guard-net".into(),
            external_database_network: "myriad-backend-ext".into(),
            compose_dir: visible_root,
            state_dir: "/host/state".into(),
            expected_guard_image: format!("{TRUSTED_GUARD_REPOSITORY}@sha256:{}", "a".repeat(64)),
            self_update_token: SecretString::new("g7N2pQ8xV4mK6rT9wY3zA5bC1dF0hJ8l"),
            allow_unpinned_dev: false,
            allowed_images: [
                "docker.io/example/backend".into(),
                "docker.io/example/frontend".into(),
                "docker.io/example/proxy".into(),
                "postgres".into(),
            ]
            .into_iter()
            .collect(),
            service_images: [
                ("backend".into(), "docker.io/example/backend".into()),
                ("persona-worker".into(), "docker.io/example/backend".into()),
                ("rig-worker".into(), "docker.io/example/backend".into()),
                (
                    "federation-worker".into(),
                    "docker.io/example/backend".into(),
                ),
                (
                    "backend-volume-init".into(),
                    "docker.io/example/backend".into(),
                ),
                ("frontend".into(), "docker.io/example/frontend".into()),
                ("proxy".into(), "docker.io/example/proxy".into()),
                ("postgres".into(), "postgres".into()),
            ]
            .into_iter()
            .collect(),
        }),
        host_compose_root: Arc::new(PathBuf::from("/srv/myriad")),
        mutation_gate: Arc::new(AtomicUsize::new(0)),
        log_read_gate: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_LOG_READS)),
    }
}

#[test]
fn self_update_accepts_tags_without_allowing_foreign_image_or_shell_input() {
    for tag in ["", "../v9.9.9", "v1.2.3;id", "evil/repo:tag"] {
        assert!(validate_self_update_tag(tag).is_err(), "accepted {tag}");
    }
    for tag in ["latest", "preview", "main", "custom-build", "v0.1.0"] {
        assert!(validate_self_update_tag(tag).is_ok());
    }
    assert!(validate_self_update_tag("v1.2.3").is_ok());
    assert!(validate_self_update_tag("dev-0123456").is_ok());
}

#[test]
fn self_update_request_rejects_repo_digest_and_command_injection_fields() {
    let injected = br#"{
        "target_tag":"v1.2.3",
        "trust_path":"dockerhub_tag",
        "repo":"docker.io/attacker/root",
        "digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "command":["sh","-c","id"]
    }"#;
    assert!(serde_json::from_slice::<SelfUpdateRequestBody>(injected).is_err());
}

#[tokio::test]
async fn self_update_requires_the_host_policy_capability_before_parsing_body() {
    let missing = Request::builder()
        .method(Method::POST)
        .uri("/_myriad/self-update")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        handle_self_update(state(), missing).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let wrong = Request::builder()
        .method(Method::POST)
        .uri("/_myriad/self-update")
        .header(SELF_UPDATE_TOKEN_HEADER, "x".repeat(40))
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        handle_self_update(state(), wrong).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let valid = Request::builder()
        .method(Method::POST)
        .uri("/_myriad/self-update")
        .header(SELF_UPDATE_TOKEN_HEADER, "g7N2pQ8xV4mK6rT9wY3zA5bC1dF0hJ8l")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        handle_self_update(state(), valid).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn mutation_gate_is_exclusive_and_clone_safe() {
    let gate = Arc::new(AtomicUsize::new(0));
    let lease = GenericMutationLease::acquire(gate.clone()).unwrap();
    let response_lease = lease.clone();
    drop(lease);
    assert_eq!(gate.load(Ordering::SeqCst), 1);
    assert!(
        gate.compare_exchange(0, SELF_UPDATE_GATE, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
    );
    drop(response_lease);
    assert_eq!(gate.load(Ordering::SeqCst), 0);
    gate.store(SELF_UPDATE_GATE, Ordering::SeqCst);
    assert!(GenericMutationLease::acquire(gate).is_err());
}

#[test]
fn self_update_rejects_nonempty_or_unsafe_job_state() {
    let state_root = tempfile::tempdir().unwrap();
    let mut state = state();
    Arc::make_mut(&mut state.config).state_dir = state_root.path().to_path_buf();
    assert!(ensure_no_business_update(&state).is_ok());
    std::fs::write(state_root.path().join("job.current"), "job-123").unwrap();
    assert!(ensure_no_business_update(&state).is_err());
}

#[test]
fn guard_identity_requires_trusted_repository_and_exact_digest() {
    let valid = format!(
        "{TRUSTED_GUARD_REPOSITORY}@sha256:{}",
        "0123456789abcdef".repeat(4)
    );
    assert!(validate_guard_image_ref(&valid, false).is_ok());
    assert!(validate_guard_image_ref("evil.example/guard@sha256:aaaaaaaa", false).is_err());
    assert!(
        validate_guard_image_ref("docker.io/somekawahitomi/myriad-updater:latest", false).is_err()
    );
    assert!(
        validate_guard_image_ref(
            &format!("{TRUSTED_GUARD_REPOSITORY}@sha256:{}", "g".repeat(64)),
            false
        )
        .is_err()
    );
    assert!(validate_guard_image_ref("myriad-updater-dev:v0.0.0-dev", true).is_ok());
}

#[test]
fn trusted_digest_canonicalizes_engine_repodigests_without_registry_prefix() {
    let digest = "869973a4d9b4aba6383fdc6aba62b6a908328aebcce748f34ac1f5590193b0b9";
    let canonical = format!("{TRUSTED_GUARD_REPOSITORY}@sha256:{digest}");
    assert_eq!(
        canonicalize_trusted_digest_ref(&format!("somekawahitomi/myriad-updater@sha256:{digest}"))
            .unwrap(),
        canonical
    );
    assert_eq!(
        canonicalize_trusted_digest_ref(&canonical).unwrap(),
        canonical
    );
    assert!(
        canonicalize_trusted_digest_ref(&format!("evil.example/myriad-updater@sha256:{digest}"))
            .is_err()
    );
    assert!(
        canonicalize_trusted_digest_ref(&format!("somekawahitomi/myriad-updater:{digest}"))
            .is_err()
    );
}

#[test]
fn host_policy_path_accepts_only_the_container_file() {
    assert!(validate_host_policy_path("/guard-policy/docker-guard.env").is_ok());
    assert!(validate_host_policy_path("guard-policy/docker-guard.env").is_err());
    assert!(validate_host_policy_path("/tmp/docker-guard.env").is_err());
    assert!(validate_host_policy_path("../etc/passwd").is_err());
}

#[test]
fn ensure_host_policy_file_writes_once_and_skips_missing_parent() {
    let missing = PathBuf::from("/no/such/myriad-policy/docker-guard.env");
    let cfg = state().config.as_ref().clone();
    assert!(ensure_host_policy_file(&cfg, &missing).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("docker-guard.env");
    assert!(ensure_host_policy_file(&cfg, &path).is_ok());
    let first = fs::read_to_string(&path).unwrap();
    assert!(first.contains("DOCKER_GUARD_IMAGE="));
    assert!(first.contains("GUARD_SELF_UPDATE_TOKEN="));
    assert!(first.contains("MYRIAD_GUARD_ENV_FILE=guard-policy/docker-guard.env"));
    let pinned = first.clone();
    assert!(ensure_host_policy_file(&cfg, &path).is_ok());
    assert_eq!(fs::read_to_string(&path).unwrap(), pinned);

    fs::write(
        &path,
        "DOCKER_GUARD_IMAGE=${DOCKER_GUARD_IMAGE:?Set DOCKER_GUARD_IMAGE in .env}\n",
    )
    .unwrap();
    assert!(ensure_host_policy_file(&cfg, &path).is_ok());
    let healed = fs::read_to_string(&path).unwrap();
    assert!(healed.contains(&cfg.expected_guard_image));
    assert!(!healed.contains("${DOCKER_GUARD_IMAGE:?"));
}

#[test]
fn ensure_host_policy_file_heals_legacy_compose_path() {
    let cfg = state().config.as_ref().clone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("docker-guard.env");
    let token = "keep-this-host-token-value-32chars";
    fs::write(
        &path,
        format!(
            "DOCKER_GUARD_IMAGE={}\n\
             GUARD_SELF_UPDATE_TOKEN={token}\n\
             GUARD_COMPOSE_PROJECT_NAME=myriad\n\
             GUARD_MYRIAD_DOCKER_NETWORK=myriad-net\n\
             GUARD_MYRIAD_ADMIN_NETWORK=myriad-admin-net\n\
             GUARD_MYRIAD_DOCKER_GUARD_NETWORK=myriad-docker-guard-net\n\
             MYRIAD_GUARD_ENV_FILE=/etc/myriad/docker-guard.env\n",
            cfg.expected_guard_image
        ),
    )
    .unwrap();
    assert!(ensure_host_policy_file(&cfg, &path).is_ok());
    let healed = fs::read_to_string(&path).unwrap();
    assert!(healed.contains(&format!("DOCKER_GUARD_IMAGE={}", cfg.expected_guard_image)));
    assert!(healed.contains(&format!("GUARD_SELF_UPDATE_TOKEN={token}")));
    assert!(healed.contains("MYRIAD_GUARD_ENV_FILE=guard-policy/docker-guard.env"));
    assert!(!healed.contains("MYRIAD_GUARD_ENV_FILE=/etc/myriad/docker-guard.env"));

    let again = healed.clone();
    assert!(ensure_host_policy_file(&cfg, &path).is_ok());
    assert_eq!(fs::read_to_string(&path).unwrap(), again);
}

fn create(service: &str, image: &str, host: Value) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&json!({
            "Image": image,
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": service,
            },
            "HostConfig": host,
        }))
        .unwrap(),
    )
}

#[test]
fn backend_create_allows_only_named_project_volumes() {
    let body = create(
        "backend",
        "docker.io/example/backend:v1",
        json!({"Binds": ["myriad_backend_cache:/app/cache:rw"]}),
    );
    assert!(validate_container_create(&state(), &body).is_ok());
}

#[test]
fn direct_storage_binds_require_exact_paths_destinations_and_modes() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        "data/federation",
        "data/federation_media",
        "data/media",
        "cache/images",
    ] {
        fs::create_dir_all(dir.path().join(path)).unwrap();
    }
    let state = state_with_visible_root(dir.path().to_owned());
    for (service, relative, destination, ro) in [
        ("backend", "data", "/app/data", false),
        ("backend-volume-init", "cache", "/app/cache", false),
        ("persona-worker", "data", "/app/data", false),
        ("rig-worker", "data", "/app/data", false),
        ("rig-worker", "cache", "/app/cache", false),
        ("federation-worker", "data", "/app/data", true),
        ("federation-worker", "data/media", "/app/data/media", false),
        (
            "federation-worker",
            "data/federation",
            "/app/data/federation",
            false,
        ),
        (
            "federation-worker",
            "data/federation_media",
            "/app/data/federation_media",
            false,
        ),
        (
            "federation-worker",
            "cache/images",
            "/tmp/cache/images",
            false,
        ),
    ] {
        let source = format!("/srv/myriad/{relative}");
        let mount = json!({"Type":"bind", "Source":source, "Target":destination, "ReadOnly":ro});
        assert!(super::validate::validate_mount(&state, service, &mount).is_ok());
        for (field, value) in [
            ("ReadOnly", json!(!ro)),
            ("Source", json!("/etc")),
            (
                "Source",
                json!(format!("/srv/myriad/{relative}/../{relative}")),
            ),
            ("Target", json!("/app/other")),
        ] {
            let mut invalid = mount.clone();
            invalid[field] = value;
            assert!(
                super::validate::validate_mount(&state, service, &invalid).is_err(),
                "{service} accepted {field}"
            );
        }
        assert!(
            super::validate::validate_bind(
                &state,
                service,
                &format!("{source}:{destination}:{}", if ro { "ro" } else { "rw" })
            )
            .is_ok()
        );
    }
    let body = create(
        "backend",
        "docker.io/example/backend:v1",
        json!({
            "Binds":["/srv/myriad/data:/app/data:rw","/srv/myriad/cache:/app/cache:rw"]
        }),
    );
    assert!(validate_container_create(&state, &body).is_ok());
}

#[cfg(unix)]
#[test]
fn direct_storage_binds_reject_missing_and_symlinked_paths() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::create_dir_all(outside.path().join("media")).unwrap();
    let state = state_with_visible_root(dir.path().to_owned());
    let mount =
        json!({"Type":"bind","Source":"/srv/myriad/data/media", "Target":"/app/data/media"});
    assert!(super::validate::validate_mount(&state, "federation-worker", &mount).is_err());
    std::os::unix::fs::symlink(outside.path(), dir.path().join("data")).unwrap();
    assert!(super::validate::validate_mount(&state, "federation-worker", &mount).is_err());
    fs::remove_file(dir.path().join("data")).unwrap();
    fs::create_dir(dir.path().join("data")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("media"), dir.path().join("data/media"))
        .unwrap();
    assert!(super::validate::validate_mount(&state, "federation-worker", &mount).is_err());
}

fn backend_volume_init_create(user: &str, init_env: &str, host: Value) -> Bytes {
    backend_volume_init_create_oneoff(user, init_env, host, "True")
}

fn backend_volume_init_create_oneoff(
    user: &str,
    init_env: &str,
    host: Value,
    oneoff: &str,
) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&json!({
            "Image": "docker.io/example/backend:v1",
            "User": user,
            "Env": [
                "DATABASE_URL=postgres://example",
                init_env,
            ],
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": "backend-volume-init",
                "com.docker.compose.oneoff": oneoff,
            },
            "HostConfig": host,
        }))
        .unwrap(),
    )
}

#[test]
fn backend_volume_init_allows_only_narrow_root_one_off() {
    let allowed = backend_volume_init_create(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "NetworkMode": "none",
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(validate_container_create(&state(), &allowed).is_ok());

    let compose_service = backend_volume_init_create_oneoff(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "NetworkMode": "none",
            "SecurityOpt": ["no-new-privileges:true"]
        }),
        "False",
    );
    assert!(validate_container_create(&state(), &compose_service).is_ok());

    let garbage_oneoff = backend_volume_init_create_oneoff(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "NetworkMode": "none",
            "SecurityOpt": ["no-new-privileges:true"]
        }),
        "true",
    );
    assert!(
        validate_container_create(&state(), &garbage_oneoff)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let missing_flag = backend_volume_init_create(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=false",
        json!({
            "AutoRemove": true,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &missing_flag)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let auto_remove_payload = backend_volume_init_create(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": true,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &auto_remove_payload)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let missing_data_volume = backend_volume_init_create(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": ["myriad_backend_cache:/app/cache:rw"],
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &missing_data_volume)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let arbitrary_root_backend = backend_volume_init_create(
        "root:root",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &arbitrary_root_backend)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let networked_initializer = backend_volume_init_create(
        "0:0",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "NetworkMode": "myriad-net",
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &networked_initializer)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let non_root_initializer = backend_volume_init_create(
        "1000:1000",
        "MYRIAD_VOLUME_INIT_ONLY=true",
        json!({
            "AutoRemove": false,
            "Binds": [
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/data:rw"
            ],
            "NetworkMode": "none",
            "SecurityOpt": ["no-new-privileges:true"]
        }),
    );
    assert!(
        validate_container_create(&state(), &non_root_initializer)
            .unwrap_err()
            .contains("narrow root init mode")
    );

    let regular_root_backend = Bytes::from(
        serde_json::to_vec(&json!({
            "Image": "docker.io/example/backend:v1",
            "User": "0:0",
            "Env": ["MYRIAD_VOLUME_INIT_ONLY=true"],
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": "backend",
                "com.docker.compose.oneoff": "True"
            },
            "HostConfig": {
                "AutoRemove": false,
                "Binds": [
                    "myriad_backend_cache:/app/cache:rw",
                    "myriad_backend_data:/app/data:rw"
                ],
                "NetworkMode": "none",
                "SecurityOpt": ["no-new-privileges:true"]
            }
        }))
        .unwrap(),
    );
    assert!(
        validate_container_create(&state(), &regular_root_backend)
            .unwrap_err()
            .contains("explicit root user")
    );
}

#[test]
fn backend_host_bind_is_denied() {
    let body = create(
        "backend",
        "docker.io/example/backend:v1",
        json!({"Binds": ["/:/host:rw"]}),
    );
    assert!(
        validate_container_create(&state(), &body)
            .unwrap_err()
            .contains("host bind")
    );
}

#[test]
fn privileged_create_is_denied() {
    let body = create(
        "frontend",
        "docker.io/example/frontend:v1",
        json!({"Privileged": true}),
    );
    assert!(
        validate_container_create(&state(), &body)
            .unwrap_err()
            .contains("Privileged")
    );
}

#[test]
fn host_runtime_and_daemon_file_write_overrides_are_denied() {
    for host in [
        json!({"Runtime": "custom-root-runtime"}),
        json!({"ContainerIDFile": "/etc/cron.d/escape"}),
        json!({"CgroupParent": "/system.slice"}),
        json!({"Annotations": {"run.oci.handler": "host-runtime"}}),
        json!({"LogConfig": {"Type": "syslog", "Config": {}}}),
    ] {
        let body = create("frontend", "docker.io/example/frontend:v1", host);
        assert!(validate_container_create(&state(), &body).is_err());
    }
}

#[test]
fn compose_v5_zero_log_config_is_treated_as_daemon_json_file() {
    let body = create(
        "frontend",
        "docker.io/example/frontend:v1",
        json!({"LogConfig": {"Type": "", "Config": {}}}),
    );
    assert!(validate_container_create(&state(), &body).is_ok());
}

#[test]
fn generic_api_cannot_recreate_tcb_services() {
    for service in ["updater", "updater-gateway", "docker-guard"] {
        let body = create(service, "docker.io/example/updater:v1", json!({}));
        assert!(
            validate_container_create(&state(), &body)
                .unwrap_err()
                .contains("generic updater API")
        );
    }
}

#[test]
fn generic_create_cannot_reserve_control_plane_container_names() {
    let body = create("backend", "docker.io/example/backend:v1", json!({}));
    for name in [
        "myriad-tcb-self-update",
        "myriad-tcb-self-update-recovery",
        "myriad-tcb-self-update-recovery-exhausted",
        "myriad-tcb-reconcile",
        "myriad-docker-guard",
        "myriad-updater",
        "myriad-updater-gateway",
    ] {
        let uri: Uri = format!("/v1.51/containers/create?name={name}")
            .parse()
            .unwrap();
        assert!(classify_request(&state(), &Method::POST, &uri, &body).is_err());
    }
}

#[test]
fn persisted_helper_identity_recovers_only_guard_created_handoff_intent() {
    let previous = format!(
        "docker.io/somekawahitomi/myriad-updater@sha256:{}",
        "a".repeat(64)
    );
    let target = format!(
        "docker.io/somekawahitomi/myriad-updater@sha256:{}",
        "b".repeat(64)
    );
    let inspect = json!({
        "Path": "/usr/local/bin/myriad-tcb-self-update",
        "HostConfig": {"NetworkMode": "none", "ReadonlyRootfs": true},
        "Config": {
            "Image": target.clone(),
            "Env": [
                format!("{}={previous}", super::super::self_update_helper::ENV_PREVIOUS_IMAGE),
                format!("{}={target}", super::super::self_update_helper::ENV_TARGET_IMAGE),
                format!("{}=v1.2.2", super::super::self_update_helper::ENV_PREVIOUS_TAG),
                format!("{}=v1.2.3", super::super::self_update_helper::ENV_TARGET_TAG),
            ]
        }
    });
    let attempt = handoff_attempt_from_inspect(&inspect).unwrap();
    assert_eq!(attempt.previous_tag, "v1.2.2");
    assert_eq!(attempt.target_tag, "v1.2.3");
    assert!(!attempt.recovery_only);
    assert!(attempt.previous_images.is_none());

    let images = [previous.clone(), target.clone(), previous.clone()];
    let mut mixed = inspect.clone();
    mixed["Config"]["Env"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!(
            "{}={}",
            super::super::self_update_helper::ENV_PREVIOUS_IMAGES,
            serde_json::to_string(&images).unwrap()
        )));
    assert_eq!(
        handoff_attempt_from_inspect(&mixed)
            .unwrap()
            .previous_images,
        Some(images)
    );

    let last = mixed["Config"]["Env"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    *last = json!(format!(
        "{}=[\"evil.example/updater@sha256:{}\"]",
        super::super::self_update_helper::ENV_PREVIOUS_IMAGES,
        "a".repeat(64)
    ));
    assert!(handoff_attempt_from_inspect(&mixed).is_err());

    let mut recovery = inspect.clone();
    recovery["Config"]["Env"]
        .as_array_mut()
        .unwrap()
        .push(json!(format!(
            "{}=1",
            super::super::self_update_helper::ENV_RECOVERY_ONLY
        )));
    assert!(
        handoff_attempt_from_inspect(&recovery)
            .unwrap()
            .recovery_only
    );

    let mut forged = inspect;
    forged["Config"]["Image"] = json!(previous);
    assert!(handoff_attempt_from_inspect(&forged).is_err());
}

#[tokio::test]
async fn orphaned_pending_handoff_becomes_a_fresh_failure() {
    let root = tempfile::tempdir().unwrap();
    let mut state = state();
    Arc::make_mut(&mut state.config).state_dir = root.path().to_path_buf();
    let path = root.path().join("self-update-last.json");
    let pending = super::super::self_update_helper::SelfUpdateLastStatus::pending_before_handoff(
        "v1.2.3".into(),
        "v1.2.2".into(),
    );
    super::super::self_update_helper::write_status(&path, &pending).unwrap();

    assert!(finalize_or_fail_orphaned_pending_handoff(&state).await);

    let status: super::super::self_update_helper::SelfUpdateLastStatus =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(matches!(
        status.status,
        super::super::self_update_helper::SelfUpdateOutcome::Failed
    ));
    assert!(
        status
            .error
            .unwrap()
            .contains("target TCB was not fully active")
    );
    assert_eq!(state.mutation_gate.load(Ordering::SeqCst), 0);
}

#[test]
fn recovery_retry_budget_survives_guard_restart() {
    let root = tempfile::tempdir().unwrap();
    let mut state = state();
    Arc::make_mut(&mut state.config).state_dir = root.path().to_path_buf();
    let attempt = HandoffAttempt {
        previous_images: None,
        previous_image: format!(
            "docker.io/somekawahitomi/myriad-updater@sha256:{}",
            "a".repeat(64)
        ),
        target_image: format!(
            "docker.io/somekawahitomi/myriad-updater@sha256:{}",
            "b".repeat(64)
        ),
        previous_tag: "v1.2.2".into(),
        target_tag: "v1.2.3".into(),
        recovery_only: true,
    };

    assert!(persist_recovery_attempt(&state, &attempt, 1));
    assert_eq!(recovery_attempt_from_status(&state, &attempt), 1);

    let status: super::super::self_update_helper::SelfUpdateLastStatus =
        serde_json::from_slice(&std::fs::read(root.path().join("self-update-last.json")).unwrap())
            .unwrap();
    assert!(matches!(
        status.status,
        super::super::self_update_helper::SelfUpdateOutcome::Pending
    ));
    assert_eq!(status.recovery_attempt, 1);
}

#[test]
fn staged_recovery_is_not_mistaken_for_successful_exit() {
    let created = json!({
        "State": {"Status": "created", "Running": false, "ExitCode": 0}
    });
    let running = json!({
        "State": {"Status": "running", "Running": true, "ExitCode": 0}
    });
    let succeeded = json!({
        "State": {"Status": "exited", "Running": false, "ExitCode": 0}
    });
    let failed = json!({
        "State": {"Status": "exited", "Running": false, "ExitCode": 1}
    });

    assert_eq!(helper_exit_code_from_inspect(&created).unwrap(), None);
    assert_eq!(helper_exit_code_from_inspect(&running).unwrap(), None);
    assert_eq!(helper_exit_code_from_inspect(&succeeded).unwrap(), Some(0));
    assert_eq!(helper_exit_code_from_inspect(&failed).unwrap(), Some(1));
}

#[test]
fn repo_digest_match_accepts_docker_hub_canonicalization_only() {
    let expected = format!(
        "docker.io/somekawahitomi/myriad-updater@sha256:{}",
        "a".repeat(64)
    );
    let canonical = format!("somekawahitomi/myriad-updater@sha256:{}", "a".repeat(64));
    assert!(digest_reference_matches(&canonical, &expected));
    assert!(!digest_reference_matches(
        &format!("attacker/myriad-updater@sha256:{}", "a".repeat(64)),
        &expected
    ));
    assert!(!digest_reference_matches(
        &format!("somekawahitomi/myriad-updater@sha256:{}", "b".repeat(64)),
        &expected
    ));
}

#[test]
fn postgres_symlink_bind_is_denied() {
    let visible = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("/etc", visible.path().join("pgdata")).unwrap();
    let state = state_with_visible_root(visible.path().to_path_buf());
    let body = create(
        "postgres",
        "postgres:18-alpine",
        json!({"Binds": ["/srv/myriad/pgdata:/var/lib/postgresql:rw"]}),
    );
    assert!(
        validate_container_create(&state, &body)
            .unwrap_err()
            .contains("symbolic links")
    );
}

#[test]
fn service_repository_mapping_rejects_cross_service_images() {
    let body = create("frontend", "docker.io/example/backend:v1", json!({}));
    assert!(
        validate_container_create(&state(), &body)
            .unwrap_err()
            .contains("fixed service repository")
    );
}

#[test]
fn bind_mount_propagation_is_denied() {
    let visible = tempfile::tempdir().unwrap();
    std::fs::create_dir(visible.path().join("pgdata")).unwrap();
    let state = state_with_visible_root(visible.path().to_path_buf());
    let string_bind = create(
        "postgres",
        "postgres:18-alpine",
        json!({"Binds": ["/srv/myriad/pgdata:/var/lib/postgresql:rw,rshared"]}),
    );
    assert!(
        validate_container_create(&state, &string_bind)
            .unwrap_err()
            .contains("propagation")
    );

    let structured_mount = create(
        "postgres",
        "postgres:18-alpine",
        json!({"Mounts": [{
            "Type": "bind",
            "Source": "/srv/myriad/pgdata",
            "Target": "/var/lib/postgresql",
            "BindOptions": {"Propagation": "rshared"}
        }]}),
    );
    assert!(
        validate_container_create(&state, &structured_mount)
            .unwrap_err()
            .contains("propagation")
    );
}

#[test]
fn exec_and_unknown_mutations_are_denied() {
    let request = Uri::from_static("/v1.51/containers/myriad-backend/exec");
    assert!(classify_request(&state(), &Method::POST, &request, &Bytes::new()).is_err());
}

#[test]
fn initializer_logs_remain_project_scoped_read_only_access() {
    let request =
        Uri::from_static("/v1.51/containers/init-container-id/logs?stdout=1&stderr=1&tail=10000");
    assert_eq!(
        classify_request(&state(), &Method::GET, &request, &Bytes::new()).unwrap(),
        Decision::ProjectContainerLogs("init-container-id".into())
    );
    assert!(classify_request(&state(), &Method::POST, &request, &Bytes::new()).is_err());

    for query in [
        "stdout=1&stderr=1&tail=all",
        "stdout=1&stderr=1&tail=10001",
        "stdout=1&stderr=1&tail=100&follow=true",
        "stdout=1&stderr=1&tail=100&unknown=true",
        "stdout=1&stderr=1",
    ] {
        let request: Uri = format!("/v1.51/containers/init-container-id/logs?{query}")
            .parse()
            .unwrap();
        assert!(
            classify_request(&state(), &Method::GET, &request, &Bytes::new()).is_err(),
            "query={query}"
        );
    }
}

#[test]
fn compose_recreate_rename_is_narrowly_allowed() {
    for name in [
        "myriad-backend",
        "myriad-backend-1",
        "myriad_backend_1",
        "0fea459923c4_myriad-backend-1",
        // The one-shot volume initializer is recreated (and therefore renamed)
        // on every update; `init_backend_volumes` depends on this.
        "myriad-backend-volume-init",
        "0fea459923c4_myriad-backend-volume-init",
        "myriad-rig-worker",
        "myriad-rig-worker-1",
        "myriad_rig-worker_1",
        "0fea459923c4_myriad-rig-worker",
    ] {
        let uri: Uri = format!("/v1.51/containers/abc123/rename?name={name}")
            .parse()
            .unwrap();
        assert!(validate_container_rename(&state(), &uri).is_ok(), "{name}");
    }

    for name in [
        "docker-guard",
        "other-backend-1",
        "abc_myriad-backend-1",
        "other-rig-worker",
        "abc_myriad-rig-worker",
        "myriad-rig-worker-2",
    ] {
        let uri: Uri = format!("/v1.51/containers/abc123/rename?name={name}")
            .parse()
            .unwrap();
        assert!(validate_container_rename(&state(), &uri).is_err(), "{name}");
    }
}

#[test]
fn image_pull_is_repository_allowlisted() {
    let allowed =
        Uri::from_static("/v1.51/images/create?fromImage=docker.io%2Fexample%2Fbackend&tag=v1");
    assert!(validate_image_pull(&state(), &allowed, &Bytes::new()).is_ok());
    let empty_platform = Uri::from_static(
        "/v1.51/images/create?fromImage=docker.io%2Fexample%2Fbackend&tag=v1&platform=",
    );
    assert!(validate_image_pull(&state(), &empty_platform, &Bytes::new()).is_ok());
    let pinned_platform = Uri::from_static(
        "/v1.51/images/create?fromImage=docker.io%2Fexample%2Fbackend&tag=v1&platform=linux%2Farm64",
    );
    assert!(validate_image_pull(&state(), &pinned_platform, &Bytes::new()).is_ok());
    let denied = Uri::from_static("/v1.51/images/create?fromImage=evil%2Fpayload&tag=latest");
    assert!(validate_image_pull(&state(), &denied, &Bytes::new()).is_err());

    let imported = Uri::from_static(
        "/v1.51/images/create?fromImage=docker.io%2Fexample%2Fbackend&tag=v1&fromSrc=https%3A%2F%2Fevil.invalid%2Fimage.tar",
    );
    assert!(validate_image_pull(&state(), &imported, &Bytes::new()).is_err());
    assert!(validate_image_pull(&state(), &allowed, &Bytes::from_static(b"tar payload")).is_err());
}

#[test]
fn image_tag_requires_allowlisted_source_and_target() {
    let allowed = Uri::from_static(
        "/v1.51/images/docker.io%2Fexample%2Fbackend:v1/tag?repo=docker.io%2Fexample%2Fbackend&tag=myriad-rollback",
    );
    assert!(classify_request(&state(), &Method::POST, &allowed, &Bytes::new()).is_ok());

    let denied_source = Uri::from_static(
        "/v1.51/images/evil%2Fpayload:v1/tag?repo=docker.io%2Fexample%2Fbackend&tag=myriad-rollback",
    );
    assert!(classify_request(&state(), &Method::POST, &denied_source, &Bytes::new()).is_err());

    let cross_repository = Uri::from_static(
        "/v1.51/images/docker.io%2Fexample%2Fbackend:v1/tag?repo=docker.io%2Fexample%2Ffrontend&tag=v1",
    );
    assert!(classify_request(&state(), &Method::POST, &cross_repository, &Bytes::new()).is_err());

    let unescaped_slashes = Uri::from_static(
        "/v1.51/images/docker.io/example/backend:v1/tag?repo=docker.io%2Fexample%2Fbackend&tag=myriad-rollback",
    );
    assert!(classify_request(&state(), &Method::POST, &unescaped_slashes, &Bytes::new()).is_ok());

    let restore_version_ref = Uri::from_static(
        "/v1.51/images/docker.io%2Fexample%2Fbackend:myriad-rollback/tag?repo=docker.io%2Fexample%2Fbackend&tag=v1",
    );
    assert!(classify_request(&state(), &Method::POST, &restore_version_ref, &Bytes::new()).is_ok());
}

#[test]
fn api_version_prefix_is_normalized() {
    assert_eq!(
        strip_api_version("/v1.51/containers/json"),
        "/containers/json"
    );
    assert_eq!(strip_api_version("/containers/json"), "/containers/json");
}

fn create_with_networking(service: &str, image: &str, host: Value, endpoints: Value) -> Bytes {
    Bytes::from(
        serde_json::to_vec(&json!({
            "Image": image,
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": service,
            },
            "HostConfig": host,
            "NetworkingConfig": {
                "EndpointsConfig": endpoints,
            },
        }))
        .unwrap(),
    )
}

#[test]
fn external_database_network_create_and_connect_are_service_scoped() {
    let s = state();
    let inspected = json!({"Name": "myriad-backend-ext"});
    let network = allowlisted_network_name(&inspected, &s.config).unwrap();
    for service in [
        "backend",
        "federation-worker",
        "persona-worker",
        "rig-worker",
    ] {
        assert!(authorize_guard_network_attachment(service, &network, &s.config).is_ok());
        assert!(authorize_guard_network_attachment(service, "foreign-db-net", &s.config).is_err());
    }
    for service in [
        "frontend",
        "proxy",
        "postgres",
        "updater",
        "updater-gateway",
        "docker-guard",
        "backend-volume-init",
        "unknown",
    ] {
        assert!(authorize_guard_network_attachment(service, &network, &s.config).is_err());
    }
    let backend = create_with_networking(
        "backend",
        "docker.io/example/backend:v1.2.3",
        json!({"NetworkMode": "myriad-backend-ext"}),
        json!({"myriad-net": {}, "myriad-backend-ext": {}}),
    );
    assert!(validate_container_create(&s, &backend).is_ok());
    let frontend = create_with_networking(
        "frontend",
        "docker.io/example/frontend:v1.2.3",
        json!({"NetworkMode": "myriad-net"}),
        json!({"myriad-net": {}, "myriad-backend-ext": {}}),
    );
    assert!(validate_container_create(&s, &frontend).is_err());
}

#[test]
fn custom_external_database_network_name_is_accepted() {
    let mut s = state();
    Arc::make_mut(&mut s.config).external_database_network = "my-custom-db-net".into();
    for service in [
        "backend",
        "federation-worker",
        "persona-worker",
        "rig-worker",
    ] {
        assert!(authorize_guard_network_attachment(service, "my-custom-db-net", &s.config).is_ok());
        assert!(
            authorize_guard_network_attachment(service, "myriad-backend-ext", &s.config).is_err()
        );
    }
    assert!(authorize_guard_network_attachment("frontend", "my-custom-db-net", &s.config).is_err());
    assert!(authorize_guard_network_attachment("updater", "my-custom-db-net", &s.config).is_err());
}

#[test]
fn builtin_fallback_network_name_is_accepted() {
    let s = state();
    // 1Panel attaches this network on its own; it is allowed for the database
    // clients without an explicit MYRIAD_BACKEND_EXTRA_NETWORK selector.
    for service in [
        "backend",
        "federation-worker",
        "persona-worker",
        "rig-worker",
    ] {
        assert!(authorize_guard_network_attachment(service, "1panel-network", &s.config).is_ok());
    }
    for service in [
        "frontend",
        "proxy",
        "postgres",
        "updater",
        "updater-gateway",
    ] {
        assert!(
            authorize_guard_network_attachment(service, "1panel-network", &s.config).is_err(),
            "{service}"
        );
    }
    let backend = create_with_networking(
        "backend",
        "docker.io/example/backend:v1.2.3",
        json!({"NetworkMode": "myriad-net"}),
        json!({"myriad-net": {}, "1panel-network": {}}),
    );
    assert!(validate_container_create(&s, &backend).is_ok());
    let frontend = create_with_networking(
        "frontend",
        "docker.io/example/frontend:v1.2.3",
        json!({"NetworkMode": "myriad-net"}),
        json!({"myriad-net": {}, "1panel-network": {}}),
    );
    assert!(validate_container_create(&s, &frontend).is_err());
}

#[test]
fn generic_api_cannot_create_any_guard_network_client() {
    let s = state();
    let backend = create_with_networking(
        "backend",
        "docker.io/example/backend:v1",
        json!({}),
        json!({"myriad-docker-guard-net": {}}),
    );
    assert!(
        validate_container_create(&s, &backend)
            .unwrap_err()
            .contains("only the updater service may attach to the docker-guard network"),
        "backend must not join guard-net at create time"
    );

    let postgres = create_with_networking(
        "postgres",
        "postgres:18-alpine",
        json!({}),
        json!({"myriad-docker-guard-net": {}}),
    );
    assert!(validate_container_create(&s, &postgres).is_err());

    let updater = create_with_networking(
        "updater",
        "docker.io/example/updater:v1",
        json!({}),
        json!({
            "myriad-admin-net": {},
            "myriad-docker-guard-net": {},
        }),
    );
    assert!(validate_container_create(&s, &updater).is_err());
}

#[test]
fn admin_network_is_allowlisted_but_guard_stays_updater_only() {
    let s = state();
    let backend = create_with_networking(
        "backend",
        "docker.io/example/backend:v1",
        json!({}),
        json!({
            "myriad-net": {},
            "myriad-admin-net": {},
        }),
    );
    assert!(
        validate_container_create(&s, &backend).is_ok(),
        "backend may dual-home business + admin nets"
    );

    let backend_guard = create_with_networking(
        "backend",
        "docker.io/example/backend:v1",
        json!({}),
        json!({
            "myriad-net": {},
            "myriad-admin-net": {},
            "myriad-docker-guard-net": {},
        }),
    );
    assert!(
        validate_container_create(&s, &backend_guard)
            .unwrap_err()
            .contains("only the updater service may attach to the docker-guard network"),
        "backend must still be denied on guard-net"
    );

    let mode_admin = create(
        "backend",
        "docker.io/example/backend:v1",
        json!({"NetworkMode": "myriad-admin-net"}),
    );
    assert!(validate_container_create(&s, &mode_admin).is_ok());

    let foreign = create_with_networking(
        "backend",
        "docker.io/example/backend:v1",
        json!({}),
        json!({"bridge": {}}),
    );
    assert!(
        validate_container_create(&s, &foreign)
            .unwrap_err()
            .contains("outside the Myriad allowlist")
    );
}

#[test]
fn generic_api_rejects_guard_network_mode_for_every_service() {
    let s = state();
    let backend = create(
        "backend",
        "docker.io/example/backend:v1",
        json!({"NetworkMode": "myriad-docker-guard-net"}),
    );
    assert!(
        validate_container_create(&s, &backend)
            .unwrap_err()
            .contains("only the updater service may attach to the docker-guard network")
    );

    let updater = create(
        "updater",
        "docker.io/example/updater:v1",
        json!({"NetworkMode": "myriad-docker-guard-net"}),
    );
    assert!(validate_container_create(&s, &updater).is_err());
}

#[test]
fn managed_services_may_still_attach_compose_network() {
    let s = state();
    for service_image in [
        ("backend", "docker.io/example/backend:v1"),
        ("frontend", "docker.io/example/frontend:v1"),
    ] {
        let body = create_with_networking(
            service_image.0,
            service_image.1,
            json!({}),
            json!({"myriad-net": {}}),
        );
        assert!(
            validate_container_create(&s, &body).is_ok(),
            "{} must still attach to compose network",
            service_image.0
        );

        let mode_body = create(
            service_image.0,
            service_image.1,
            json!({"NetworkMode": "myriad-net"}),
        );
        assert!(
            validate_container_create(&s, &mode_body).is_ok(),
            "{} NetworkMode=compose network must remain allowed",
            service_image.0
        );
    }

    assert!(authorize_guard_network_attachment("backend", "myriad-net", &s.config).is_ok());
    assert!(authorize_guard_network_attachment("postgres", "myriad-net", &s.config).is_ok());

    let updater = create_with_networking(
        "updater",
        "docker.io/example/updater:v1",
        json!({}),
        json!({"myriad-net": {}}),
    );
    assert!(validate_container_create(&s, &updater).is_err());
    assert!(authorize_guard_network_attachment("updater", "myriad-net", &s.config).is_err());
}

#[test]
fn endpoint_identity_overrides_are_denied() {
    let s = state();
    assert!(
        validate_endpoint_settings(
            "backend",
            &json!({"Aliases": ["backend", "myriad-backend"]}),
            &s.config,
        )
        .is_ok()
    );
    for endpoint in [
        json!({"Aliases": ["postgres"]}),
        json!({"IPAMConfig": {"IPv4Address": "172.28.0.2"}}),
        json!({"MacAddress": "02:42:ac:1c:00:02"}),
        json!({"DriverOpts": {"com.example.host": "true"}}),
        json!({"DNSNames": ["postgres"]}),
    ] {
        assert!(validate_endpoint_settings("backend", &endpoint, &s.config).is_err());
    }
}

#[test]
fn custom_project_keeps_official_service_aliases_without_impersonation() {
    let mut config = (*state().config).clone();
    config.project = "isolated-test".into();
    for service in ["backend", "persona-worker", "federation-worker"] {
        assert!(
            validate_endpoint_settings(
                service,
                &json!({"Aliases": [service, format!("myriad-{service}")]}),
                &config
            )
            .is_ok()
        );
        assert!(
            validate_endpoint_settings(service, &json!({"Aliases": ["myriad-postgres"]}), &config)
                .is_err()
        );
    }
}

#[test]
fn guard_network_attachment_policy_is_updater_only() {
    let s = state();
    assert!(
        authorize_guard_network_attachment("backend", "myriad-docker-guard-net", &s.config)
            .is_err()
    );
    assert!(
        authorize_guard_network_attachment("frontend", "myriad-docker-guard-net", &s.config)
            .is_err()
    );
    assert!(
        authorize_guard_network_attachment("postgres", "myriad-docker-guard-net", &s.config)
            .is_err()
    );
    assert!(
        authorize_guard_network_attachment("updater", "myriad-docker-guard-net", &s.config).is_ok()
    );
}

#[test]
fn network_connect_classify_requires_container_field() {
    let uri = Uri::from_static("/v1.51/networks/myriad-docker-guard-net/connect");
    let missing = classify_request(&state(), &Method::POST, &uri, &Bytes::from_static(b"{}"));
    assert!(missing.unwrap_err().contains("Container"));

    let body = Bytes::from(serde_json::to_vec(&json!({"Container": "myriad-backend-1"})).unwrap());
    let decision = classify_request(&state(), &Method::POST, &uri, &body).unwrap();
    assert_eq!(
        decision,
        Decision::ProjectNetworkMutation {
            network: "myriad-docker-guard-net".into(),
            container: "myriad-backend-1".into(),
            endpoint: None,
        }
    );
}

#[test]
fn managed_project_service_and_network_helpers() {
    let s = state();
    let backend = json!({
        "Config": {
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": "backend",
            }
        }
    });
    assert_eq!(
        managed_project_service(&backend, &s.config).as_deref(),
        Some("backend")
    );

    let foreign = json!({
        "Config": {
            "Labels": {
                "com.docker.compose.project": "other",
                "com.docker.compose.service": "backend",
            }
        }
    });
    assert!(managed_project_service(&foreign, &s.config).is_none());
    assert!(managed_project_service_for_logs(&foreign, &s.config).is_none());

    for tcb_service in ["docker-guard", "updater-gateway"] {
        let tcb = json!({
            "Config": {
                "Labels": {
                    "com.docker.compose.project": "myriad",
                    "com.docker.compose.service": tcb_service,
                }
            }
        });
        assert_eq!(
            managed_project_service_for_logs(&tcb, &s.config).as_deref(),
            Some(tcb_service)
        );
        assert!(managed_project_service(&tcb, &s.config).is_none());
    }

    let guard_net = json!({"Name": "myriad-docker-guard-net"});
    assert_eq!(
        allowlisted_network_name(&guard_net, &s.config).as_deref(),
        Some("myriad-docker-guard-net")
    );
    let other_net = json!({"Name": "bridge"});
    assert!(allowlisted_network_name(&other_net, &s.config).is_none());

    // The rig worker is a managed service: the updater may inspect, stop and
    // start it and read its logs. In another project it is as foreign as any.
    for (project, managed) in [("myriad", true), ("other", false)] {
        let rig_worker = json!({
            "Config": {
                "Labels": {
                    "com.docker.compose.project": project,
                    "com.docker.compose.service": "rig-worker",
                }
            }
        });
        let expected = managed.then_some("rig-worker");
        assert_eq!(
            managed_project_service(&rig_worker, &s.config).as_deref(),
            expected
        );
        assert_eq!(
            managed_project_service_for_logs(&rig_worker, &s.config).as_deref(),
            expected
        );
    }
    for network in ["myriad-admin-net", "myriad-docker-guard-net"] {
        assert!(authorize_guard_network_attachment("rig-worker", network, &s.config).is_err());
    }
    assert!(authorize_guard_network_attachment("rig-worker", "myriad-net", &s.config).is_ok());

    // Connect path: non-updater + guard-net is denied once labels/name are resolved.
    let service = managed_project_service(&backend, &s.config).unwrap();
    let network = allowlisted_network_name(&guard_net, &s.config).unwrap();
    assert!(
        authorize_guard_network_attachment(&service, &network, &s.config)
            .unwrap_err()
            .contains("only the updater service may attach")
    );

    let updater = json!({
        "Config": {
            "Labels": {
                "com.docker.compose.project": "myriad",
                "com.docker.compose.service": "updater",
            }
        }
    });
    let service = managed_project_service(&updater, &s.config).unwrap();
    assert!(authorize_guard_network_attachment(&service, &network, &s.config).is_ok());

    // Compose business network stays open to managed services.
    let compose_net = json!({"Name": "myriad-net"});
    let network = allowlisted_network_name(&compose_net, &s.config).unwrap();
    let service = managed_project_service(&backend, &s.config).unwrap();
    assert!(authorize_guard_network_attachment(&service, &network, &s.config).is_ok());
}

#[test]
fn federation_worker_has_fixed_role_and_resource_boundary() {
    let state = state();
    let request = json!({
        "Image": "docker.io/example/backend:v1.2.3", "User": "1000:1000",
        "Cmd": ["/app/myriad-federation-worker"],
        "Env": ["MYRIAD_PROCESS_ROLE=federation-worker", "DATA_DIR=/app/data",
            "CACHE_DIR=/tmp/cache", "SERVER_PORT=1103", "SERVER_HOST=0.0.0.0"],
        "Labels": {"com.docker.compose.project": "myriad", "com.docker.compose.service": "federation-worker"},
        "Healthcheck": {"Test": ["CMD", "/usr/bin/wget", "--spider", "-q", "http://localhost:1103/health"]},
        "HostConfig": {"ReadonlyRootfs": true, "CapDrop": ["ALL"], "Memory": 536870912,
            "NanoCpus": 500000000, "PidsLimit": 64, "SecurityOpt": ["no-new-privileges:true"],
            "Tmpfs": {"/tmp": "size=32m,mode=1777"},
            "Binds": ["myriad_backend_data:/app/data:ro"], "NetworkMode": "myriad-net"}
    });
    let validate = |value: &Value| {
        validate_container_create(&state, &Bytes::from(serde_json::to_vec(value).unwrap()))
    };
    assert!(validate(&request).is_ok());
    for mode in ["myriad-net", "myriad-backend-ext"] {
        let mut external = request.clone();
        external["HostConfig"]["NetworkMode"] = json!(mode);
        external["NetworkingConfig"] = json!({"EndpointsConfig": {
            "myriad-net": {}, "myriad-backend-ext": {}
        }});
        assert!(
            validate(&external).is_ok(),
            "external DB rejected with mode {mode}"
        );
    }
    // Writable access is restricted to exact volume/subpath/destination tuples.
    for (source, subpath, target) in [
        ("myriad_backend_data", "federation", "/app/data/federation"),
        (
            "myriad_backend_data",
            "federation_media",
            "/app/data/federation_media",
        ),
        ("myriad_backend_data", "media", "/app/data/media"),
        ("myriad_backend_cache", "images", "/tmp/cache/images"),
    ] {
        let mount = json!({"Type":"volume", "Source":source, "Target":target,
            "ReadOnly":false, "VolumeOptions":{"Subpath":subpath, "NoCopy":true}});
        let mut mounted = request.clone();
        mounted["HostConfig"]["Mounts"] = json!([mount]);
        assert!(validate(&mounted).is_ok(), "rejected {subpath}");
        for (pointer, replacement) in [
            ("/HostConfig/Mounts/0/VolumeOptions/Subpath", json!("agent")),
            (
                "/HostConfig/Mounts/0/VolumeOptions/Subpath",
                json!("../federation"),
            ),
            ("/HostConfig/Mounts/0/VolumeOptions/Subpath", json!("")),
            ("/HostConfig/Mounts/0/Target", json!("/app/data")),
            ("/HostConfig/Mounts/0/Source", json!("other_backend_data")),
            ("/HostConfig/Mounts/0/VolumeOptions/NoCopy", json!(false)),
        ] {
            let mut invalid = mounted.clone();
            *invalid.pointer_mut(pointer).unwrap() = replacement;
            assert!(
                validate(&invalid).is_err(),
                "accepted {pointer} for {subpath}"
            );
        }
    }
    for (path, value) in [
        ("/Cmd", json!(["/app/myriad-backend"])),
        ("/Entrypoint", json!(["/bin/sh"])),
        ("/User", json!("0:0")),
        ("/HostConfig/ReadonlyRootfs", json!(false)),
        ("/HostConfig/PidsLimit", json!(-1)),
        ("/HostConfig/Memory", json!(0)),
        ("/HostConfig/NanoCpus", json!(0)),
        ("/HostConfig/Tmpfs", json!({"/app": "size=32m"})),
        ("/HostConfig/NetworkMode", json!("myriad-admin-net")),
        (
            "/HostConfig/Binds",
            json!(["myriad_backend_data:/app/data:rw"]),
        ),
        (
            "/HostConfig/Binds",
            json!(["myriad_backend_cache:/app/cache:ro"]),
        ),
        (
            "/Healthcheck/Test",
            json!(["CMD-SHELL", "touch /tmp/escape"]),
        ),
    ] {
        let mut altered = request.clone();
        if path == "/Entrypoint" {
            altered["Entrypoint"] = value;
        } else {
            *altered.pointer_mut(path).unwrap() = value;
        }
        assert!(validate(&altered).is_err(), "accepted override {path}");
    }
    let mut altered = request.clone();
    altered["Env"]
        .as_array_mut()
        .unwrap()
        .push(json!("LD_PRELOAD=/app/data/payload.so"));
    assert!(validate(&altered).is_err());
}

#[test]
fn persona_worker_has_fixed_command_resources_and_first_party_mounts() {
    let state = state();
    let request = json!({
        "Image":"docker.io/example/backend:v1.2.3", "User":"1000:1000",
        "Cmd":["/app/myriad-persona-worker"],
        "Env":["MYRIAD_PROCESS_ROLE=persona-worker","DATA_DIR=/app/data","CACHE_DIR=/app/cache",
            "SERVER_PORT=1103","SERVER_HOST=0.0.0.0","PERSONA_WEB_UPSTREAM=http://backend:1103",
            "MYRIAD_MCP_GATEWAY_URL=http://mcp-gateway:8080/mcp","MYRIAD_MCP_GATEWAY_TOKEN=test-token-000000000000000000000000"],
        "Labels":{"com.docker.compose.project":"myriad","com.docker.compose.service":"persona-worker"},
        "Healthcheck":{"Test":["CMD","/usr/bin/wget","--spider","-q","http://localhost:1103/health"]},
        "HostConfig":{"ReadonlyRootfs":true,"CapDrop":["ALL"],"Memory":1073741824,
            "NanoCpus":1000000000,"PidsLimit":64,"SecurityOpt":["no-new-privileges:true"],
            "Tmpfs":{"/tmp":"size=32m,mode=1777"},"NetworkMode":"myriad-net",
            "Binds":["myriad_backend_data:/app/data:rw","myriad_backend_cache:/app/cache:rw"]}
    });
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    assert!(validate(&request).is_ok());
    for mode in ["myriad-net", "myriad-backend-ext"] {
        let mut external = request.clone();
        external["HostConfig"]["NetworkMode"] = json!(mode);
        external["NetworkingConfig"] = json!({"EndpointsConfig": {
            "myriad-net": {}, "myriad-backend-ext": {}
        }});
        assert!(
            validate(&external).is_ok(),
            "external DB rejected with mode {mode}"
        );
    }

    for (path, value) in [
        ("/Cmd", json!(["/app/myriad-backend"])),
        ("/User", json!("0:0")),
        ("/HostConfig/Memory", json!(0)),
        ("/HostConfig/NanoCpus", json!(2000000000)),
        ("/HostConfig/PidsLimit", json!(-1)),
        ("/HostConfig/ReadonlyRootfs", json!(false)),
        ("/HostConfig/NetworkMode", json!("myriad-admin-net")),
        (
            "/HostConfig/Binds",
            json!(["/var/run/docker.sock:/var/run/docker.sock:rw"]),
        ),
        (
            "/HostConfig/Binds",
            json!(["myriad_backend_data:/app/cache:rw"]),
        ),
        ("/Env/5", json!("PERSONA_WEB_UPSTREAM=http://evil:1103")),
        ("/Env/5", json!("UPDATER_GATEWAY_SECRET=not-permitted")),
    ] {
        let mut invalid = request.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        assert!(validate(&invalid).is_err(), "accepted {path}");
    }

    // Where rig jobs run may be declared, with the two values the backend
    // starts on and no other.
    let declaring = |values: &[&str]| {
        let mut declared = request.clone();
        let env = declared["Env"].as_array_mut().unwrap();
        env.extend(
            values
                .iter()
                .map(|value| json!(format!("MYRIAD_RIG_JOBS={value}"))),
        );
        declared
    };
    for value in ["here", "worker"] {
        assert!(validate(&declaring(&[value])).is_ok(), "refused {value:?}");
    }
    for value in [
        "",
        "Worker",
        "HERE",
        "worker ",
        " here",
        "true",
        "worker,here",
    ] {
        assert!(
            validate(&declaring(&[value])).is_err(),
            "accepted {value:?}"
        );
    }
    assert!(validate(&declaring(&["worker", "worker"])).is_err());
    assert!(validate(&declaring(&["worker", "here"])).is_err());
    let mut bare = request.clone();
    bare["Env"]
        .as_array_mut()
        .unwrap()
        .push(json!("MYRIAD_RIG_JOBS"));
    assert!(validate(&bare).is_err());
}

/// A rig worker create request inside its contract.
fn rig_worker_request() -> Value {
    json!({
        "Image":"docker.io/example/backend:v1.2.3", "User":"1000:1000",
        "Cmd":["/app/myriad-rig-worker"],
        "Env":["MYRIAD_PROCESS_ROLE=rig-worker","DATA_DIR=/app/data","CACHE_DIR=/app/cache",
            "SERVER_PORT=1103","SERVER_HOST=0.0.0.0","DATABASE_URL=postgres://db/myriad"],
        "Labels":{"com.docker.compose.project":"myriad","com.docker.compose.service":"rig-worker"},
        "Healthcheck":{"Test":["CMD","/usr/bin/wget","--spider","-q","http://localhost:1103/health"]},
        "HostConfig":{"ReadonlyRootfs":true,"CapDrop":["ALL"],"Memory":2147483648i64,
            "NanoCpus":2000000000i64,"PidsLimit":64,"SecurityOpt":["no-new-privileges:true"],
            "Tmpfs":{"/tmp":"size=32m,mode=1777"},"NetworkMode":"myriad-net",
            "Binds":["myriad_backend_data:/app/data:rw","myriad_backend_cache:/app/cache:rw"]}
    })
}

/// `request` with the member at `pointer` set, added when it is not there yet.
fn with_member(request: &Value, pointer: &str, value: Value) -> Value {
    let mut altered = request.clone();
    let (parent, key) = pointer.rsplit_once('/').unwrap();
    altered
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert(key.into(), value);
    altered
}

#[test]
fn rig_worker_inside_its_contract_is_accepted() {
    let state = state();
    let request = rig_worker_request();
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    assert!(validate(&request).is_ok());

    // Below the ceilings is inside the contract.
    let mut smaller = request.clone();
    smaller["HostConfig"]["Memory"] = json!(1073741824);
    smaller["HostConfig"]["NanoCpus"] = json!(500000000);
    smaller["HostConfig"]["PidsLimit"] = json!(32);
    assert!(validate(&smaller).is_ok());

    // An external PostgreSQL network beside the business network.
    for mode in ["myriad-net", "myriad-backend-ext"] {
        let mut external = request.clone();
        external["HostConfig"]["NetworkMode"] = json!(mode);
        external["NetworkingConfig"] = json!({"EndpointsConfig": {
            "myriad-net": {"Aliases": ["rig-worker", "myriad-rig-worker"]},
            "myriad-backend-ext": {}
        }});
        assert!(
            validate(&external).is_ok(),
            "external DB rejected with mode {mode}"
        );
    }

    // Every key the worker may carry, with values made up for this run.
    let secret = || uuid::Uuid::new_v4().simple().to_string();
    let mut full = request.clone();
    full["Env"].as_array_mut().unwrap().extend(
        [
            format!("JWT_SECRET={}{}", secret(), secret()),
            format!("MYRIAD_DATA_KEY={}", secret()),
            "CORS_ORIGINS=https://site.example".into(),
            "ENVIRONMENT=production".into(),
            "FRONTEND_URL=https://site.example".into(),
            "BASE_URL=https://site.example".into(),
            "RUST_LOG=info".into(),
            "TZ=Asia/Singapore".into(),
            "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
            "MYRIAD_VERSION=v1.2.3".into(),
            "MYRIAD_COMMIT_SHA=0123456789abcdef".into(),
        ]
        .map(Value::String),
    );
    assert!(validate(&full).is_ok());

    // The same two mounts as structured named volumes.
    let mut structured = request.clone();
    structured["HostConfig"]
        .as_object_mut()
        .unwrap()
        .remove("Binds");
    structured["HostConfig"]["Mounts"] = json!([
        {"Type":"volume","Source":"myriad_backend_data","Target":"/app/data"},
        {"Type":"volume","Source":"myriad_backend_cache","Target":"/app/cache"}
    ]);
    assert!(validate(&structured).is_ok());

    // And as the deployment root's real data and cache directories.
    let dir = tempfile::tempdir().unwrap();
    for kind in ["data", "cache"] {
        fs::create_dir(dir.path().join(kind)).unwrap();
    }
    let direct_state = state_with_visible_root(dir.path().to_owned());
    let mut direct = request.clone();
    direct["HostConfig"]["Binds"] = json!([
        "/srv/myriad/data:/app/data:rw",
        "/srv/myriad/cache:/app/cache:rw"
    ]);
    assert!(
        validate_container_create(
            &direct_state,
            &Bytes::from(serde_json::to_vec(&direct).unwrap())
        )
        .is_ok()
    );
}

#[test]
fn rig_worker_outside_its_contract_is_refused() {
    let state = state();
    let request = rig_worker_request();
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    assert!(validate(&request).is_ok());

    for (pointer, value) in [
        // Command and entrypoint.
        ("/Cmd", json!(["/app/myriad-backend"])),
        ("/Cmd", json!(["/app/myriad-persona-worker"])),
        ("/Cmd", json!(["/app/myriad-rig-worker", "--serve"])),
        ("/Cmd", json!(["/bin/sh", "-c", "/app/myriad-rig-worker"])),
        ("/Cmd", Value::Null),
        ("/Entrypoint", json!(["/bin/sh"])),
        ("/Entrypoint", json!(["/app/myriad-rig-worker"])),
        // Identity and root filesystem.
        ("/User", json!("0:0")),
        ("/User", json!("root")),
        ("/User", json!("1000:0")),
        ("/User", Value::Null),
        ("/HostConfig/ReadonlyRootfs", json!(false)),
        ("/HostConfig/ReadonlyRootfs", Value::Null),
        // Capabilities and privilege.
        ("/HostConfig/CapDrop", json!([])),
        ("/HostConfig/CapDrop", json!(["NET_RAW"])),
        ("/HostConfig/CapAdd", json!(["NET_ADMIN"])),
        ("/HostConfig/Privileged", json!(true)),
        ("/HostConfig/SecurityOpt", json!([])),
        ("/HostConfig/SecurityOpt", json!(["seccomp=unconfined"])),
        (
            "/HostConfig/SecurityOpt",
            json!(["no-new-privileges:true", "apparmor=unconfined"]),
        ),
        // Resources: over the ceiling, zero, negative, absent.
        ("/HostConfig/Memory", json!(2147483649i64)),
        ("/HostConfig/Memory", json!(0)),
        ("/HostConfig/Memory", json!(-1)),
        ("/HostConfig/Memory", Value::Null),
        ("/HostConfig/NanoCpus", json!(2000000001i64)),
        ("/HostConfig/NanoCpus", json!(0)),
        ("/HostConfig/NanoCpus", Value::Null),
        ("/HostConfig/PidsLimit", json!(65)),
        ("/HostConfig/PidsLimit", json!(0)),
        ("/HostConfig/PidsLimit", json!(-1)),
        ("/HostConfig/PidsLimit", Value::Null),
        // Temporary storage and health command.
        ("/HostConfig/Tmpfs", json!({"/tmp": "size=1g,mode=1777"})),
        (
            "/HostConfig/Tmpfs",
            json!({"/tmp": "size=32m,mode=1777,exec"}),
        ),
        (
            "/HostConfig/Tmpfs",
            json!({"/tmp": "size=32m,mode=1777", "/app": "size=32m"}),
        ),
        ("/HostConfig/Tmpfs", Value::Null),
        (
            "/Healthcheck/Test",
            json!(["CMD-SHELL", "touch /tmp/escape"]),
        ),
        (
            "/Healthcheck/Test",
            json!([
                "CMD",
                "/usr/bin/wget",
                "--spider",
                "-q",
                "http://localhost:1103/"
            ]),
        ),
        ("/Healthcheck", Value::Null),
        // Mounts beyond the two first-party volumes.
        (
            "/HostConfig/Binds",
            json!([
                "myriad_backend_data:/app/data:rw",
                "myriad_backend_cache:/app/cache:rw",
                "myriad_backend_data:/app/extra:rw"
            ]),
        ),
        ("/HostConfig/Binds", json!(["other_data:/app/data:rw"])),
        (
            "/HostConfig/Binds",
            json!(["myriad_backend_data:/app/cache:rw"]),
        ),
        ("/HostConfig/Binds", json!(["/etc:/app/data:rw"])),
        (
            "/HostConfig/Binds",
            json!(["/var/run/docker.sock:/var/run/docker.sock:rw"]),
        ),
        (
            "/HostConfig/Binds",
            json!(["/var/run/docker.sock:/app/data:ro"]),
        ),
        (
            "/HostConfig/Mounts",
            json!([{"Type":"volume","Source":"myriad_backend_data","Target":"/app/data/media",
                "VolumeOptions":{"Subpath":"media","NoCopy":true}}]),
        ),
        (
            "/HostConfig/Mounts",
            json!([{"Type":"volume","Source":"myriad_backend_data","Target":"/app/data",
                "VolumeOptions":{"Subpath":"merope"}}]),
        ),
        (
            "/HostConfig/Mounts",
            json!([{"Type":"tmpfs","Target":"/app/data"}]),
        ),
        (
            "/HostConfig/Mounts",
            json!([{"Type":"bind","Source":"/var/run/docker.sock","Target":"/var/run/docker.sock"}]),
        ),
        // Networks other than the business one (and the database's).
        ("/HostConfig/NetworkMode", json!("myriad-admin-net")),
        ("/HostConfig/NetworkMode", json!("myriad-docker-guard-net")),
        ("/HostConfig/NetworkMode", json!("host")),
        (
            "/NetworkingConfig",
            json!({"EndpointsConfig": {"myriad-net": {}, "myriad-admin-net": {}}}),
        ),
        (
            "/NetworkingConfig",
            json!({"EndpointsConfig": {"myriad-docker-guard-net": {}}}),
        ),
        (
            "/NetworkingConfig",
            json!({"EndpointsConfig": {"myriad-net": {"Aliases": ["backend"]}}}),
        ),
        (
            "/HostConfig/PortBindings",
            json!({"1103/tcp": [{"HostPort": "1103"}]}),
        ),
        // The image is the backend's repository and no other.
        ("/Image", json!("docker.io/example/frontend:v1.2.3")),
        ("/Image", json!("docker.io/attacker/backend:v1.2.3")),
        ("/Image", json!("postgres:18")),
    ] {
        let altered = with_member(&request, pointer, value.clone());
        assert!(validate(&altered).is_err(), "accepted {pointer}={value}");
    }
}

#[test]
fn rig_worker_environment_is_an_allowlist_with_fixed_runtime_values() {
    let state = state();
    let request = rig_worker_request();
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    let with_env = |edit: &dyn Fn(&mut Vec<Value>)| {
        let mut altered = request.clone();
        edit(altered["Env"].as_array_mut().unwrap());
        altered
    };
    let made_up = uuid::Uuid::new_v4().simple().to_string();

    // A key outside the list, the rig-job declaration included: the worker
    // runs jobs whatever it says, so it is not a key it may carry.
    for entry in [
        "MYRIAD_RIG_JOBS=worker".to_owned(),
        "MYRIAD_RIG_JOBS=here".to_owned(),
        "MYRIAD_RIG_JOBS_AT_ONCE=4".to_owned(),
        "MYRIAD_MCP_GATEWAY_URL=http://mcp-gateway:8080/mcp".to_owned(),
        format!("MYRIAD_MCP_GATEWAY_TOKEN={made_up}"),
        "PERSONA_WEB_UPSTREAM=http://backend:1103".to_owned(),
        "TRUST_PROXY_HEADERS=true".to_owned(),
        "TRUST_PROXY_PEERS=172.28.0.0/16".to_owned(),
        format!("UPDATER_GATEWAY_SECRET={made_up}"),
        format!("UPDATE_TOKEN={made_up}"),
        "LD_PRELOAD=/app/data/payload.so".to_owned(),
        "HTTP_PROXY=http://proxy.example:3128".to_owned(),
        "PATH=/app/data/bin:/usr/bin".to_owned(),
        "NOT_AN_ASSIGNMENT".to_owned(),
    ] {
        let altered = with_env(&|env| env.push(json!(entry)));
        assert!(validate(&altered).is_err(), "accepted {entry}");
    }

    // A key twice, with the same value or another.
    for entry in [
        "DATABASE_URL=postgres://db/myriad",
        "DATABASE_URL=postgres://other/myriad",
        "DATA_DIR=/app/data",
        "MYRIAD_PROCESS_ROLE=web",
    ] {
        let altered = with_env(&|env| env.push(json!(entry)));
        assert!(validate(&altered).is_err(), "accepted a second {entry}");
    }

    // A fixed value changed, emptied or left out.
    for (index, fixed) in [
        "MYRIAD_PROCESS_ROLE=rig-worker",
        "DATA_DIR=/app/data",
        "CACHE_DIR=/app/cache",
        "SERVER_PORT=1103",
        "SERVER_HOST=0.0.0.0",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(request["Env"][index], fixed);
        let (key, _) = fixed.split_once('=').unwrap();
        for value in [
            "",
            "persona-worker",
            "web",
            "/app/other",
            "/tmp/cache",
            "8080",
            "127.0.0.1",
        ] {
            let altered = with_env(&|env| env[index] = json!(format!("{key}={value}")));
            assert!(validate(&altered).is_err(), "accepted {key}={value}");
        }
        let altered = with_env(&|env| {
            env.remove(index);
        });
        assert!(validate(&altered).is_err(), "accepted missing {key}");
    }

    let mut absent = request.clone();
    absent.as_object_mut().unwrap().remove("Env");
    assert!(validate(&absent).is_err());
}

#[test]
fn compiled_policy_creates_the_rig_worker_from_the_backend_repository_only() {
    let mut state = state();
    let policy = compiled_service_images();
    assert_eq!(policy["rig-worker"], policy["backend"]);
    Arc::make_mut(&mut state.config).service_images = policy;
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    let mut request = rig_worker_request();
    assert!(validate(&request).is_err());
    request["Image"] = json!("docker.io/somekawahitomi/myriad-backend:v1.2.3");
    assert!(validate(&request).is_ok());
    request["Image"] = json!("docker.io/somekawahitomi/myriad-frontend:v1.2.3");
    assert!(validate(&request).is_err());
}

#[test]
fn only_the_rig_worker_service_may_run_the_rig_worker_command() {
    let state = state();
    let validate =
        |v: &Value| validate_container_create(&state, &Bytes::from(serde_json::to_vec(v).unwrap()));
    for service in ["backend", "persona-worker", "federation-worker", "frontend"] {
        let mut request = rig_worker_request();
        request["Labels"]["com.docker.compose.service"] = json!(service);
        if service == "frontend" {
            request["Image"] = json!("docker.io/example/frontend:v1.2.3");
        }
        assert!(validate(&request).is_err(), "{service} ran the rig worker");
    }
    let mut foreign = rig_worker_request();
    foreign["Labels"]["com.docker.compose.project"] = json!("other");
    assert!(validate(&foreign).is_err());
}

#[tokio::test]
async fn healthy_mixed_deployment_is_accepted_and_stale_pending_does_not_lock_it() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::Builder::new()
        .prefix("myriad-mixed-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let images: [String; 3] = std::array::from_fn(|i| {
        format!(
            "{TRUSTED_GUARD_REPOSITORY}@sha256:{}",
            ["a", "b", "c"][i].repeat(64)
        )
    });
    let expected_images = images.clone();
    let daemon = tokio::spawn(async move {
        for _ in 0..3 {
            for (i, service) in ["docker-guard", "updater", "updater-gateway"]
                .iter()
                .enumerate()
            {
                let id = format!("sha256:{}", ["d", "e", "f"][i].repeat(64));
                let container = json!({"Image": id, "Config": {"Image": images[i], "Labels": {
                    "com.docker.compose.project": "myriad", "com.docker.compose.service": service
                }}, "State": {"Running": true, "Health": {"Status": "healthy"}}});
                let image = json!({"Id": id, "RepoDigests": [images[i]], "Config": {"Env": [format!("MYRIAD_VERSION=v0.4.{}", 6 + i)]}});
                for (path, value) in [
                    (format!("/containers/myriad-{service}/json"), container),
                    (format!("/images/{id}/json"), image),
                ] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                        let read = stream.read(&mut buf).await.unwrap();
                        assert!(read > 0);
                        request.extend_from_slice(&buf[..read]);
                    }
                    assert!(String::from_utf8_lossy(&request).starts_with(&format!("GET {path} ")));
                    let body = value.to_string();
                    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                }
            }
        }
    });
    let mut state = state();
    let cfg = Arc::make_mut(&mut state.config);
    cfg.socket_path = socket;
    cfg.state_dir = dir.path().to_path_buf();
    let stack = super::startup::healthy_stack(&state.config).await.unwrap();
    assert_eq!(
        super::self_update::recovery_images(&stack),
        Some(expected_images.clone())
    );
    assert_eq!(stack[1].version, "v0.4.7");
    let attempt = HandoffAttempt {
        previous_image: expected_images[0].clone(),
        previous_images: Some(expected_images),
        target_image: format!("{TRUSTED_GUARD_REPOSITORY}@sha256:{}", "9".repeat(64)),
        previous_tag: "v0.4.7".into(),
        target_tag: "v0.4.14".into(),
        recovery_only: false,
    };
    assert!(super::self_update::previous_stack_is_healthy(&state, &attempt).await);

    let pending = super::super::self_update_helper::SelfUpdateLastStatus::pending_before_handoff(
        "v0.4.14".into(),
        "v0.4.6".into(),
    );
    let path = dir.path().join("self-update-last.json");
    super::super::self_update_helper::write_status(&path, &pending).unwrap();
    assert!(finalize_or_fail_orphaned_pending_handoff(&state).await);
    assert_eq!(state.mutation_gate.load(Ordering::SeqCst), 0);
    let last: super::super::self_update_helper::SelfUpdateLastStatus =
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        last.status,
        super::super::self_update_helper::SelfUpdateOutcome::Failed
    );
    daemon.await.unwrap();
}

#[tokio::test]
async fn startup_waits_for_interrupted_reconciliation_to_finish() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::Builder::new()
        .prefix("myriad-startup-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("docker.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let daemon = tokio::spawn(async move {
        for running in [true, false] {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let read = stream.read(&mut buf).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buf[..read]);
            }
            assert!(
                String::from_utf8_lossy(&request)
                    .starts_with("GET /containers/myriad-tcb-reconcile/json ")
            );
            let body = json!({"State": {"Running": running}}).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let mut state = state();
    Arc::make_mut(&mut state.config).socket_path = socket;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        super::self_update::wait_for_stopped_helper(&state, super::STARTUP_RECONCILE_NAME),
    )
    .await
    .unwrap()
    .unwrap();
    daemon.await.unwrap();
}

#[tokio::test]
async fn startup_releases_its_gate_when_docker_recovers_without_guard_restart() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("docker.sock");
    let mut state = state();
    let cfg = Arc::make_mut(&mut state.config);
    cfg.socket_path = socket.clone();
    cfg.state_dir = dir.path().into();
    super::startup::schedule_reconciliation(state.clone());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_ne!(state.mutation_gate.load(Ordering::SeqCst), 0);
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    let daemon = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await;
            stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.mutation_gate.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    daemon.abort();
}

#[tokio::test]
async fn guard_accepts_before_preparation_and_records_preparation_failure() {
    let root = tempfile::tempdir().unwrap();
    let mut state = state();
    let cfg = Arc::make_mut(&mut state.config);
    cfg.state_dir = root.path().into();
    cfg.socket_path = root.path().join("unavailable.sock");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/_myriad/self-update")
        .header(
            SELF_UPDATE_TOKEN_HEADER,
            state.config.self_update_token.expose(),
        )
        .body(Body::from(
            r#"{"target_tag":"preview","trust_path":"dockerhub_tag"}"#,
        ))
        .unwrap();
    let response = handle_self_update(state.clone(), request).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let accepted = super::super::self_update_helper::read_status(root.path())
        .unwrap()
        .unwrap();
    assert_eq!(
        accepted.status,
        super::super::self_update_helper::SelfUpdateOutcome::Pending
    );
    for _ in 0..100 {
        tokio::task::yield_now().await;
        if state.mutation_gate.load(Ordering::SeqCst) == 0 {
            break;
        }
    }
    let failed = super::super::self_update_helper::read_status(root.path())
        .unwrap()
        .unwrap();
    assert_eq!(
        failed.status,
        super::super::self_update_helper::SelfUpdateOutcome::Failed
    );
    assert_eq!(state.mutation_gate.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn startup_does_not_finalize_a_request_still_owned_by_the_worker() {
    let root = tempfile::tempdir().unwrap();
    let mut state = state();
    Arc::make_mut(&mut state.config).state_dir = root.path().into();
    let mut pending =
        super::super::self_update_helper::SelfUpdateLastStatus::pending_before_handoff(
            String::new(),
            "v0.5.3".into(),
        );
    pending.queued = true;
    super::super::self_update_helper::write_status(
        &root.path().join("self-update-last.json"),
        &pending,
    )
    .unwrap();
    assert!(!finalize_or_fail_orphaned_pending_handoff(&state).await);
    assert_eq!(
        super::super::self_update_helper::read_status(root.path())
            .unwrap()
            .unwrap(),
        pending
    );
}

// The normal test suite checks policy without a daemon. This explicit smoke
// sends real Compose create/recreate requests through the production handler.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires local Docker, Compose and alpine:3.20"]
async fn storage_guard_accepts_real_compose_mounts() {
    use std::process::{Command, Output};
    fn checked(output: Output) -> Vec<u8> {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = format!("myriad-storage-{}", uuid::Uuid::new_v4().simple());
    let endpoint = std::env::var("DOCKER_HOST").unwrap_or_else(|_| {
        String::from_utf8(checked(
            Command::new("docker")
                .args([
                    "context",
                    "inspect",
                    "--format",
                    "{{.Endpoints.docker.Host}}",
                ])
                .output()
                .unwrap(),
        ))
        .unwrap()
        .trim()
        .to_owned()
    });
    let socket = endpoint
        .strip_prefix("unix://")
        .expect("local Unix Docker socket required");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_owned();
    let env = root.join(".env");
    fs::write(&env, "MYRIAD_TAG=fixture\nUPDATER_TAG=fixture\nPROXY_TAG=fixture\nPOSTGRES_PASSWORD=fixture\nPERSONA_DB_PASSWORD=fixture\nFEDERATION_DB_PASSWORD=fixture\nJWT_SECRET=fixture\nMYRIAD_SETUP_SECRET=fixture\nGUARD_SELF_UPDATE_TOKEN=fixture\nUPDATE_TOKEN=fixture\nUPDATER_GATEWAY_SECRET=fixture\n").unwrap();
    let production: Value = serde_json::from_slice(&checked(
        Command::new("docker")
            .args(["compose", "--project-directory"])
            .arg(&root)
            .arg("--env-file")
            .arg(&env)
            .arg("-f")
            .arg(repo.join("docker-compose.yml"))
            .args(["config", "--no-env-resolution", "--format", "json"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    for path in [
        "data/federation",
        "data/federation_media",
        "data/media",
        "cache/images",
    ] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    let services = ["backend", "persona-worker", "federation-worker"];
    let mut model = json!({"services":{}});
    for service in services {
        let original = &production["services"][service];
        let mut config = json!({"image":"alpine:3.20", "network_mode":"none"});
        for key in [
            "user",
            "read_only",
            "cap_drop",
            "security_opt",
            "tmpfs",
            "pids_limit",
            "deploy",
            "environment",
            "command",
            "volumes",
            "healthcheck",
        ] {
            if let Some(value) = original.get(key) {
                config[key] = value.clone();
            }
        }
        model["services"][service] = config;
    }
    let file = root.join("compose.json");
    fs::write(&file, serde_json::to_vec(&model).unwrap()).unwrap();
    struct Cleanup {
        file: PathBuf,
        project: String,
        endpoint: String,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = Command::new("docker")
                .env("DOCKER_HOST", &self.endpoint)
                .args(["compose", "-p", &self.project, "-f"])
                .arg(&self.file)
                .args(["down", "--remove-orphans"])
                .output();
        }
    }
    let _cleanup = Cleanup {
        file: file.clone(),
        project: project.clone(),
        endpoint: endpoint.clone(),
    };
    let mut state = state_with_visible_root(root.clone());
    state.host_compose_root = Arc::new(root);
    let cfg = Arc::make_mut(&mut state.config);
    cfg.project = project.clone();
    cfg.socket_path = socket.into();
    cfg.allowed_images.insert("alpine".into());
    for service in services {
        cfg.service_images.insert(service.into(), "alpine".into());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("tcp://{}", listener.local_addr().unwrap());
    let router = axum::Router::new()
        .fallback(super::forward::handle)
        .with_state(state);
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    for _ in 0..2 {
        checked(
            Command::new("docker")
                .env("DOCKER_HOST", &host)
                .args(["compose", "-p", &project, "-f"])
                .arg(&file)
                .args(["create", "--pull", "never", "--force-recreate"])
                .output()
                .unwrap(),
        );
    }
    for service in services {
        let name = format!("{project}-{service}-1");
        let inspection: Value = serde_json::from_slice(&checked(
            Command::new("docker")
                .env("DOCKER_HOST", &endpoint)
                .args(["inspect", &name])
                .output()
                .unwrap(),
        ))
        .unwrap();
        let actual = inspection[0]["Mounts"].as_array().unwrap();
        for expected in model["services"][service]["volumes"].as_array().unwrap() {
            let mount = actual
                .iter()
                .find(|m| m["Destination"] == expected["target"])
                .unwrap();
            assert_eq!(mount["Type"], "bind");
            assert_eq!(mount["Source"], expected["source"]);
            assert_eq!(mount["RW"], expected["read_only"] != true);
        }
    }
    server.abort();
}

#[tokio::test]
async fn missing_containers_return_404_but_foreign_or_failed_inspects_stay_denied() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for (method, suffix) in [
        (Method::GET, "json"),
        (Method::POST, "stop"),
        (Method::GET, "logs?stdout=1&tail=10"),
    ] {
        for (status, body, expected) in [
            (404, json!({"message":"missing"}), StatusCode::NOT_FOUND),
            (
                500,
                json!({"message":"daemon unavailable"}),
                StatusCode::FORBIDDEN,
            ),
            (
                200,
                json!({"Config":{"Labels":{"com.docker.compose.project":"foreign","com.docker.compose.service":"backend"}}}),
                StatusCode::FORBIDDEN,
            ),
        ] {
            let dir = tempfile::tempdir_in("/tmp").unwrap();
            let socket = dir.path().join("docker.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let daemon = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let n = stream.read(&mut request).await.unwrap();
                assert!(
                    String::from_utf8_lossy(&request[..n])
                        .starts_with("GET /containers/backend/json ")
                );
                let body = body.to_string();
                stream.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
                // Rejected/absent requests must never reach the daemon a second time.
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(50), listener.accept())
                        .await
                        .is_err()
                );
            });
            let mut state = state();
            Arc::make_mut(&mut state.config).socket_path = socket;
            let request = Request::builder()
                .method(method.clone())
                .uri(format!("/v1.48/containers/backend/{suffix}"))
                .body(Body::empty())
                .unwrap();
            let response = super::forward::handle(
                axum::extract::State(state),
                axum::extract::ConnectInfo("127.0.0.1:12345".parse().unwrap()),
                request,
            )
            .await;
            assert_eq!(
                response.status(),
                expected,
                "{method} {suffix} / daemon {status}"
            );
            daemon.await.unwrap();
        }
    }
}
