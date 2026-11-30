//! Business upgrades through the real daemon API. Only Docker and application health are mocked.
use super::*;
use base64::Engine;
use std::io::Write;

const TARGET: &str = "dev-bbbbbbb";

impl Mock {
    /// One line per container stop, in the order the stops arrived: `api stop
    /// <container>` from the Docker API here, `compose stop <services>` from
    /// the Compose command.
    fn record(&self, event: &str) {
        let mut events = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("events"))
            .unwrap();
        writeln!(events, "{event}").unwrap();
    }

    /// The rig worker is a container of its own: absent until Compose creates
    /// it (`rig-created` holds the tag it was created from), running while
    /// `rig-running` exists.
    fn rig_worker_response(&self, request: &str) -> (&'static str, String) {
        if self.root.join("rig-inspect-refused").exists() {
            let refusal = json!({"message":"container authorization failed"});
            return ("403 Forbidden", refusal.to_string());
        }
        let Ok(created) = fs::read_to_string(self.root.join("rig-created")) else {
            let missing = json!({"message":"container does not exist"});
            return ("404 Not Found", missing.to_string());
        };
        if request.starts_with("POST ") {
            self.record("api stop myriad-rig-worker");
            let _ = fs::remove_file(self.root.join("rig-running"));
            return ("200 OK", String::new());
        }
        let image = if created.trim() == TARGET { NEW } else { OLD };
        let running = self.root.join("rig-running").exists();
        let health = if self.root.join("rig-unhealthy").exists() {
            "starting"
        } else {
            "healthy"
        };
        let container = json!({"Image":image,"Config":{"Labels":{"com.docker.compose.project":"myriad"}},"State":{"Running":running,"Health":{"Status":health}}});
        ("200 OK", container.to_string())
    }

    pub(super) fn business_response(&self, request: &str) -> Option<(&'static str, String)> {
        if !self.root.join("business").exists() {
            return None;
        }
        if request.contains("/containers/myriad-rig-worker/") {
            return Some(self.rig_worker_response(request));
        }
        let version = fs::read_to_string(self.root.join("app-version")).unwrap();
        let version = version.trim();
        let id = if version == TARGET { NEW } else { OLD };
        let running = self.root.join("app-running").exists();
        if request.starts_with("POST ") && (request.contains("/stop") || request.contains("/kill"))
        {
            let file = if request.contains("postgres") {
                "pg-running"
            } else {
                "app-running"
            };
            if let Some(container) = request
                .split_once("/containers/")
                .and_then(|(_, rest)| rest.split('/').next())
            {
                self.record(&format!("api stop {container}"));
            }
            let _ = fs::remove_file(self.root.join(file));
            return Some(("200 OK", String::new()));
        }
        let value = if request.contains("/images/") && !request.contains("/images/create") {
            if request.starts_with("POST ") {
                return Some(("200 OK", String::new()));
            }
            let old = request.contains("v0.5.3")
                || request.contains("myriad-rollback")
                || request.contains("aaaa");
            let image = if old { OLD } else { NEW };
            let mut labels = json!({"org.opencontainers.image.revision":"bbbbbbb"});
            if self.root.join("split-worker").exists() {
                labels["io.myriad.runtime.federation-worker"] = "1".into();
                labels["io.myriad.proxy.federation-routing"] = "1".into();
            }
            if self.root.join("rig-capable").exists() {
                labels["io.myriad.runtime.rig-worker"] = "1".into();
            }
            if !self.root.join("legacy-template").exists() {
                for variant in ["bundled", "external"] {
                    if let Ok(bytes) = fs::read(
                        self.root
                            .join(format!("state/cache/compose-bbbbbbb-{variant}.yaml")),
                    ) {
                        labels[format!("io.myriad.compose.{variant}")] =
                            base64::engine::general_purpose::STANDARD
                                .encode(bytes)
                                .into();
                    }
                }
            }
            json!({"Id":image,"RepoDigests":[format!("docker.io/example/backend@{image}")],"Config":{"Labels":labels}})
        } else if request.contains("/containers/json") {
            let mut containers = Vec::new();
            if self.root.join("split-worker").exists() {
                containers.push(json!({"Id":"worker", "Names":["/myriad-federation-worker"]}));
            }
            if self.root.join("rig-created").exists() {
                containers.push(json!({"Id":"rig", "Names":["/myriad-rig-worker"]}));
            }
            json!(containers)
        } else if request.contains("/containers/myriad-proxy/") {
            json!({"Image":OLD,"Config":{"Env":["PROXY_FEDERATION_UPSTREAM=http://federation-worker:1103"],"Labels":{"com.docker.compose.project":"myriad"}},"State":{"Running":true,"Health":{"Status":"healthy"}}})
        } else if request.contains("/containers/postgres/")
            || request.contains("/containers/myriad-postgres/")
        {
            json!({"Image":OLD,"Config":{"Labels":{"com.docker.compose.project":"myriad"}},"State":{"Running":self.root.join("pg-running").exists(),"Health":{"Status":"healthy"}}})
        } else if request.contains("/containers/myriad-")
            || request.contains("/containers/backend/")
        {
            let env = if self.root.join("split-worker").exists() {
                vec!["MYRIAD_PROCESS_ROLE=web"]
            } else {
                vec![]
            };
            json!({"Image":id,"Config":{"Image":format!("docker.io/example/backend:{version}"),"Env":env,"Labels":{"com.docker.compose.project":"myriad"}},"State":{"Running":running,"Health":{"Status":"healthy"}}})
        } else if request.contains("/networks/") {
            json!({"Name":"myriad-net"})
        } else if request.contains("backend:1103/health") {
            json!({"version":version,"commit_sha":"1234567890123456789012345678901234567890","db_connected":true,"migrations_applied":true,"routes_full":true,"storage_writable":true})
        } else {
            return None;
        };
        Some(("200 OK", value.to_string()))
    }
}

impl Daemon {
    async fn business(cut: &str) -> Self {
        let daemon = Self::new(0, false, false).await;
        let root = &daemon.mock.root;
        fs::write(root.join("business"), "").unwrap();
        fs::write(root.join("cut-point"), cut).unwrap();
        fs::write(root.join("app-version"), "v0.5.3").unwrap();
        fs::write(root.join("app-running"), "").unwrap();
        let mut env = fs::OpenOptions::new()
            .append(true)
            .open(root.join(".env"))
            .unwrap();
        writeln!(env, "JWT_SECRET={TOKEN}\nBACKEND_IMAGE=docker.io/example/backend\nFRONTEND_IMAGE=docker.io/example/frontend\nDATABASE_URL=postgres://fixture/db").unwrap();
        let model = json!({"name":"myriad", "services": {
            "backend":{"container_name":"myriad-backend","image":"docker.io/example/backend:${MYRIAD_TAG}","networks":{"default":{}},"volumes":["backend_data:/app/data","backend_cache:/app/cache"]},
            "frontend":{"container_name":"myriad-frontend","image":"docker.io/example/frontend:${MYRIAD_TAG}","networks":{"default":{}}},
            "backend-volume-init":{"image":"docker.io/example/backend:${MYRIAD_TAG}"}
        }, "volumes":{"backend_data":{},"backend_cache":{}}, "networks":{"default":{"name":"myriad-net"}}});
        fs::create_dir_all(root.join("state/cache")).unwrap();
        fs::create_dir_all(root.join("state/compose")).unwrap();
        fs::write(root.join("state/compose/compose.yaml"), model.to_string()).unwrap();
        fs::remove_file(root.join("compose.yaml")).unwrap();
        std::os::unix::fs::symlink("state/compose/compose.yaml", root.join("compose.yaml"))
            .unwrap();
        fs::write(
            root.join("state/cache/compose-bbbbbbb-external.yaml"),
            model.to_string(),
        )
        .unwrap();
        let real_docker = Command::new("sh")
            .args(["-c", "command -v docker"])
            .output()
            .unwrap();
        assert!(real_docker.status.success());
        fs::write(root.join("real-docker"), real_docker.stdout).unwrap();
        // A barrier is inside the mocked Docker operation, not inside production code.
        // It records the real update reaching that operation, then waits to be killed.
        fs::write(
            root.join("docker"),
            r##"#!/bin/sh
set -eu
barrier() {
  if [ "$(cat "$TEST_ROOT/cut-point")" = "$1" ]; then
    echo "$1" > "$TEST_ROOT/reached"
    while :; do sleep 1; done
  fi
}
case "$1" in
  info) echo '{"ServerVersion":"28.0.0","SecurityOptions":[]}' ;;
  ps) echo 'volume-init' ;;
  wait) echo 0 ;;
  logs) echo 'storage ready' ;;
  compose)
    tag=$(sed -n 's/^MYRIAD_TAG=//p' "$TEST_ROOT/.env")
    case " $* " in
      *' version '*) echo '2.39.0' ;;
      *' config '*) exec "$(cat "$TEST_ROOT/real-docker")" "$@" ;;
      *' stop '*)
        case " $* " in *' postgres '*) rm -f "$TEST_ROOT/pg-running"; exit 0 ;; esac
        all="$*"
        echo "compose stop ${all##* -t 30 }" >> "$TEST_ROOT/events"
        rm -f "$TEST_ROOT/app-running"
        barrier stopped ;;
      *' up '*|*' start '*)
        case " $* " in
          *' postgres '*) touch "$TEST_ROOT/pg-running" ;;
          *' backend-volume-init '*)
            barrier swapped
            if [ -f "$TEST_ROOT/fail-new-init" ]; then
              [ ! -d "$TEST_ROOT/pgdata" ] || echo migrated > "$TEST_ROOT/pgdata/record"
              echo 'injected initializer failure' >&2
              exit 1
            fi ;;
          *)
            printf '%s\n' "$*" >> "$TEST_ROOT/app-commands"
            echo "$tag" > "$TEST_ROOT/app-version"
            touch "$TEST_ROOT/app-running"
            echo "$tag" >> "$TEST_ROOT/app-starts"
            barrier started
            # A cut at `started` leaves web up and the rig worker not yet created.
            case " $* " in *' rig-worker '*)
              echo "$tag" > "$TEST_ROOT/rig-created"
              touch "$TEST_ROOT/rig-running" ;;
            esac ;;
        esac ;;
      *) echo "unexpected compose call: $*" >&2; exit 8 ;;
    esac ;;
  *) echo "unexpected docker call: $*" >&2; exit 9 ;;
esac
"##,
        )
        .unwrap();
        daemon
    }

    async fn business_update(&self) -> String {
        let response = self
            .post(
                "/update",
                json!({"target_commit":TARGET,"mode":"commit","allow_compose_override":true,"confirm_risk":true}),
            )
            .await;
        let code = response.status();
        let body: Value = response.json().await.unwrap();
        assert!(code.is_success(), "{code}: {body}");
        body["job_id"].as_str().unwrap().into()
    }

    async fn job(&self, id: &str) -> Value {
        self.client
            .get(format!("{}/jobs/{id}", self.url))
            .header("X-Update-Token", TOKEN)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn wait_at_cut(&self, job: &str) {
        for _ in 0..400 {
            if self.mock.root.join("reached").exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("did not reach cut point: {}", self.job(job).await);
    }
}

#[tokio::test]
async fn business_upgrade_completes_from_http_request_and_stays_completed_after_restart() {
    let mut daemon = Daemon::business("").await;
    daemon.start().await;
    let id = daemon.business_update().await;
    for _ in 0..400 {
        let status = daemon.status().await;
        if daemon.job(&id).await["status"] == "succeeded"
            && status["maintenance_active"] == false
            && status["job_in_flight"].is_null()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        daemon.job(&id).await["status"],
        "succeeded",
        "{}",
        daemon.job(&id).await
    );
    assert_eq!(daemon.status().await["maintenance_active"], false);
    assert!(daemon.status().await["job_in_flight"].is_null());
    assert_eq!(
        fs::read_to_string(daemon.mock.root.join("app-version"))
            .unwrap()
            .trim(),
        TARGET
    );
    let starts = fs::read_to_string(daemon.mock.root.join("app-starts")).unwrap();
    daemon.power_cut();
    daemon.start().await;
    assert_eq!(daemon.status().await["current_version"], TARGET);
    assert_eq!(daemon.status().await["maintenance_active"], false);
    assert_eq!(
        fs::read_to_string(daemon.mock.root.join("app-starts")).unwrap(),
        starts
    );
}

#[tokio::test]
async fn business_power_cut_after_stop_restores_old_services_without_user_input() {
    let mut daemon = Daemon::business("stopped").await;
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.wait_at_cut(&id).await;
    assert_eq!(daemon.status().await["maintenance_active"], true);
    assert!(!daemon.mock.root.join("app-running").exists());
    daemon.power_cut();
    fs::remove_file(daemon.mock.root.join("reached")).unwrap();
    fs::write(daemon.mock.root.join("cut-point"), "started").unwrap();
    daemon.start().await;
    daemon.wait_at_cut(&id).await;
    assert_eq!(daemon.status().await["maintenance_active"], true);
    daemon.power_cut();
    fs::write(daemon.mock.root.join("cut-point"), "").unwrap();
    daemon.start().await;
    daemon.completed_job(&id, "failed").await;
    assert!(daemon.mock.root.join("app-running").exists());
    assert_eq!(
        fs::read_to_string(daemon.mock.root.join("app-version"))
            .unwrap()
            .trim(),
        "v0.5.3"
    );
    assert_eq!(daemon.status().await["maintenance_active"], false);
    assert!(daemon.status().await["job_in_flight"].is_null());
}

#[tokio::test]
async fn business_power_cut_after_swap_completes_without_user_input() {
    for cut in ["swapped", "started"] {
        let mut daemon = Daemon::business(cut).await;
        daemon.start().await;
        let id = daemon.business_update().await;
        daemon.wait_at_cut(&id).await;
        assert!(
            fs::read_to_string(daemon.mock.root.join(".env"))
                .unwrap()
                .contains(&format!("MYRIAD_TAG={TARGET}\n"))
        );
        if cut == "started" {
            assert!(daemon.mock.root.join("app-running").exists());
            assert_eq!(
                fs::read_to_string(daemon.mock.root.join("app-version"))
                    .unwrap()
                    .trim(),
                TARGET
            );
        }
        daemon.power_cut();
        fs::write(daemon.mock.root.join("cut-point"), "").unwrap();
        daemon.start().await;
        daemon.completed_job(&id, "succeeded").await;
        assert_eq!(daemon.job(&id).await["status"], "succeeded", "cut={cut}");
        assert_eq!(
            daemon.status().await["maintenance_active"],
            false,
            "cut={cut}"
        );
        assert_eq!(daemon.status().await["current_version"], TARGET);
        assert!(daemon.status().await["job_in_flight"].is_null());
    }
}

impl Daemon {
    fn bundled_database(&self) {
        let root = &self.mock.root;
        let env = fs::read_to_string(root.join(".env"))
            .unwrap()
            .replace("MYRIAD_DB_MODE=external", "MYRIAD_DB_MODE=bundled");
        fs::write(
            root.join(".env"),
            format!("{env}POSTGRES_PASSWORD=fixture\n"),
        )
        .unwrap();
        fs::create_dir(root.join("pgdata")).unwrap();
        fs::write(root.join("pgdata/record"), "original").unwrap();
        fs::write(root.join("pg-running"), "").unwrap();
        let mut model: Value =
            serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
        model["services"]["postgres"] = json!({"image":"postgres:18", "container_name":"myriad-postgres", "volumes":[{"type":"bind","source":"./pgdata","target":"/var/lib/postgresql"}]});
        fs::write(root.join("compose.yaml"), model.to_string()).unwrap();
        fs::write(
            root.join("state/cache/compose-bbbbbbb-bundled.yaml"),
            model.to_string(),
        )
        .unwrap();
        let copy = root.join("cp");
        fs::write(
            &copy,
            r##"#!/bin/sh
set -eu
/bin/cp "$@"
for destination; do :; done
cut=$(cat "$TEST_ROOT/cut-point")
case "$cut:$destination" in
  snapshot-copied:*.tmp|restore-copied:*/pgdata)
    touch "$TEST_ROOT/reached"
    while :; do sleep 1; done ;;
esac
"##,
        )
        .unwrap();
        fs::set_permissions(copy, fs::Permissions::from_mode(0o755)).unwrap();
    }

    async fn completed_job(&self, id: &str, expected: &str) {
        for _ in 0..400 {
            let status = self.status().await;
            if self.job(id).await["status"] == expected
                && status["maintenance_active"] == false
                && status["job_in_flight"].is_null()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "expected {expected} without maintenance: {}",
            self.job(id).await
        );
    }
}

#[tokio::test]
async fn bundled_upgrade_and_snapshot_power_cut_preserve_database() {
    for cut in ["", "snapshot-copied", "swapped", "started"] {
        let mut daemon = Daemon::business(cut).await;
        daemon.bundled_database();
        daemon.start().await;
        let id = daemon.business_update().await;
        if cut.is_empty() {
            daemon.completed_job(&id, "succeeded").await;
        } else {
            daemon.wait_at_cut(&id).await;
            daemon.power_cut();
            fs::write(daemon.mock.root.join("cut-point"), "").unwrap();
            daemon.start().await;
        }
        daemon
            .completed_job(
                &id,
                if cut == "snapshot-copied" {
                    "failed"
                } else {
                    "succeeded"
                },
            )
            .await;
        assert_eq!(
            fs::read_to_string(daemon.mock.root.join("pgdata/record")).unwrap(),
            "original",
            "cut={cut}"
        );
        assert_eq!(daemon.status().await["maintenance_active"], false);
        assert!(daemon.status().await["job_in_flight"].is_null());
        assert_eq!(
            daemon.status().await["current_version"],
            if cut == "snapshot-copied" {
                "v0.5.3"
            } else {
                TARGET
            }
        );
    }
}

#[tokio::test]
async fn failed_upgrade_and_power_cut_during_restore_recover_old_compose_and_database() {
    for cut in ["", "restore-copied"] {
        let mut daemon = Daemon::business(cut).await;
        daemon.bundled_database();
        let root = daemon.mock.root.clone();
        let before = fs::read(root.join("compose.yaml")).unwrap();
        // The new version changes its definition, then its initializer fails.
        let mut target: Value = serde_json::from_slice(&before).unwrap();
        target["services"]["backend"]["environment"] = json!({"NEW_SETTING":"1"});
        fs::write(
            root.join("state/cache/compose-bbbbbbb-bundled.yaml"),
            target.to_string(),
        )
        .unwrap();
        fs::write(root.join("fail-new-init"), "").unwrap();
        daemon.start().await;
        let id = daemon.business_update().await;
        if !cut.is_empty() {
            daemon.wait_at_cut(&id).await;
            daemon.power_cut();
            fs::write(root.join("cut-point"), "").unwrap();
            daemon.start().await;
        }
        daemon.completed_job(&id, "failed").await;
        assert_eq!(fs::read(root.join("compose.yaml")).unwrap(), before);
        assert_eq!(
            fs::read_to_string(root.join("pgdata/record")).unwrap(),
            "original"
        );
        assert_eq!(daemon.status().await["current_version"], "v0.5.3");
        assert!(root.join("app-running").exists());
        assert!(root.join("pg-running").exists());
    }
}

#[tokio::test]
async fn upgrade_writes_the_target_compose_but_preserves_storage() {
    let mut daemon = Daemon::business("").await;
    let root = &daemon.mock.root;
    fs::write(root.join("split-worker"), "").unwrap();
    let mut current: Value =
        serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
    current["services"]["federation-worker"] = json!({"image":"docker.io/example/backend:${MYRIAD_TAG}","container_name":"myriad-federation-worker", "volumes":[{"type":"volume","source":"backend_data","target":"/app/data","read_only":true}]});
    for subpath in ["federation", "federation_media"] {
        current["services"]["federation-worker"]["volumes"].as_array_mut().unwrap().push(json!({"type":"volume","source":"backend_data","target":format!("/app/data/{subpath}"),"volume":{"subpath":subpath,"nocopy":true}}));
    }
    current["services"]["federation-worker"]["volumes"].as_array_mut().unwrap().push(json!({"type":"volume","source":"backend_cache","target":"/tmp/cache/images","volume":{"subpath":"images","nocopy":true}}));
    current["volumes"] = json!({"backend_data":{"name":"myriad_backend_data"}, "backend_cache":{}});
    current["services"]["backend"]["extra_hosts"] = json!(["db.example:192.0.2.1"]);
    current["services"]["backend"]["environment"] = json!({"DATABASE_URL":"postgres://custom/database","CUSTOM_SETTING":"keep", "MYRIAD_PROCESS_ROLE":"web"});
    current["services"]["frontend"]["ports"] = json!(["8088:80"]);
    current["services"]["proxy"] = json!({"image":"example/proxy:keep"});
    fs::write(root.join("compose.yaml"), current.to_string()).unwrap();
    let mut target = current.clone();
    // A panel may have resolved old image tags to literals. The target template
    // supplies its own image expression; old text is not an upgrade requirement.
    for name in [
        "backend",
        "frontend",
        "backend-volume-init",
        "federation-worker",
    ] {
        current["services"][name]["image"] = current["services"][name]["image"]
            .as_str()
            .unwrap()
            .replace("${MYRIAD_TAG}", "v0.5.3")
            .into();
    }
    fs::write(root.join("compose.yaml"), current.to_string()).unwrap();
    target["services"]["federation-worker"]["volumes"].as_array_mut().unwrap().push(json!({"type":"volume","source":"backend_data","target":"/app/data/media","volume":{"subpath":"media","nocopy":true}}));
    target["services"]["frontend"]["ports"] = json!(["80:80"]);
    target["services"]["backend"]["environment"] =
        json!({"DATABASE_URL":"${DATABASE_URL}","NEW_SETTING":"1", "MYRIAD_PROCESS_ROLE":"web"});
    target["services"]["proxy"]["image"] = json!("example/proxy:do-not-upgrade");
    target["volumes"]["backend_data"]["name"] = json!("would-lose-data");
    fs::write(
        root.join("state/cache/compose-bbbbbbb-external.yaml"),
        target.to_string(),
    )
    .unwrap();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    assert!(
        fs::read_to_string(daemon.mock.root.join("app-commands"))
            .unwrap()
            .contains("federation-worker")
    );
    let after: Value =
        serde_json::from_slice(&fs::read(daemon.mock.root.join("compose.yaml")).unwrap()).unwrap();
    // Version-owned configuration changes, while the installed data source stays put.
    assert_eq!(after["services"]["backend"]["image"], target["services"]["backend"]["image"]);
    assert_eq!(after["services"]["backend"]["environment"], target["services"]["backend"]["environment"]);
    assert_eq!(after["services"]["frontend"]["ports"][0]["published"], "80");
    assert_eq!(after["services"]["frontend"]["ports"][0]["target"], 80);
    assert_eq!(after["services"]["proxy"], target["services"]["proxy"]);
    assert_eq!(after["volumes"]["backend_data"]["name"], "myriad_backend_data");
    assert_eq!(after["services"]["backend"]["volumes"][0]["source"], "backend_data");
    assert!(
        after["services"]["federation-worker"]["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mount| mount["target"] == "/app/data/media")
    );
}

#[tokio::test]
async fn legacy_target_without_embedded_compose_uses_source_cache() {
    let mut daemon = Daemon::business("").await;
    fs::write(daemon.mock.root.join("legacy-template"), "").unwrap();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
}

#[tokio::test]
async fn historical_rollback_preserves_a_subsequent_storage_migration() {
    let mut daemon = Daemon::business("").await;
    daemon.bundled_database();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    let snapshot = daemon.job(&id).await["snapshot_id"].clone();
    let root = &daemon.mock.root;
    let mut migrated: Value = serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
    for service in ["backend", "backend-volume-init"] {
        migrated["services"][service]["volumes"] = json!([
            {"type":"bind", "source":"./data", "target":"/app/data", "bind":{"create_host_path":false}},
            {"type":"bind", "source":"./cache", "target":"/app/cache", "bind":{"create_host_path":false}}
        ]);
    }
    migrated.as_object_mut().unwrap().remove("volumes");
    for kind in ["data", "cache"] { fs::create_dir(root.join(kind)).unwrap(); }
    fs::write(root.join("data/new-media"), "after migration").unwrap();
    fs::write(root.join("pgdata/record"), "after upgrade").unwrap();
    fs::write(root.join("compose.yaml"), migrated.to_string()).unwrap();
    let response = daemon.post("/rollback", json!({"snapshot_id":snapshot})).await;
    assert!(response.status().is_success());
    let job: Value = response.json().await.unwrap();
    daemon.completed_job(job["job_id"].as_str().unwrap(), "succeeded").await;
    let restored: Value = serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
    assert!(restored["volumes"].get("backend_data").is_none());
    for service in ["backend", "backend-volume-init"] {
        assert_eq!(restored["services"][service]["volumes"][0]["type"], "bind");
        assert_eq!(restored["services"][service]["volumes"][0]["source"], "./data");
    }
    assert_eq!(fs::read_to_string(root.join("data/new-media")).unwrap(), "after migration");
    assert_eq!(fs::read_to_string(root.join("pgdata/record")).unwrap(), "original");
    assert_eq!(daemon.status().await["current_version"], "v0.5.3");
}

#[tokio::test]
async fn status_remains_available_when_recovery_is_interrupted_again() {
    let mut daemon = Daemon::business("swapped").await;
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.wait_at_cut(&id).await;
    daemon.power_cut();
    fs::remove_file(daemon.mock.root.join("reached")).unwrap();
    fs::write(daemon.mock.root.join("cut-point"), "started").unwrap();
    daemon.start().await;
    daemon.wait_at_cut(&id).await;
    assert_eq!(daemon.status().await["maintenance_active"], true);
    assert_eq!(daemon.status().await["current_version"], "v0.5.3");
    let starts = fs::read_to_string(daemon.mock.root.join("app-starts")).unwrap();
    daemon.power_cut();
    fs::write(daemon.mock.root.join("cut-point"), "").unwrap();
    daemon.start().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(
        fs::read_to_string(daemon.mock.root.join("app-starts")).unwrap(),
        starts
    );
}

#[tokio::test]
async fn business_upgrade_keeps_direct_binds_when_target_still_uses_named_volumes() {
    let mut daemon = Daemon::business("").await;
    let root = &daemon.mock.root;
    let mut installed: Value = serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
    installed["services"]["backend"]["volumes"] = json!([
        {"type":"bind","source":"./data","target":"/app/data","bind":{"create_host_path":false}},
        {"type":"bind","source":"./cache","target":"/app/cache","bind":{"create_host_path":false}}
    ]);
    installed.as_object_mut().unwrap().remove("volumes");
    for kind in ["data", "cache"] { fs::create_dir(root.join(kind)).unwrap(); }
    fs::write(root.join("compose.yaml"), installed.to_string()).unwrap();
    // The cached target remains the old named-volume template from business().
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    let after: Value = serde_json::from_slice(&fs::read(daemon.mock.root.join("compose.yaml")).unwrap()).unwrap();
    for service in ["backend", "backend-volume-init"] {
        for (index, kind) in ["data", "cache"].iter().enumerate() {
            let mount = &after["services"][service]["volumes"][index];
            assert_eq!(mount["type"], "bind");
            assert_eq!(mount["source"], format!("./{kind}"));
            assert_eq!(mount["bind"]["create_host_path"], false);
        }
    }
    assert!(after["volumes"].get("backend_data").is_none());
}

/// What Compose resolves into a rig worker inside its contract.
fn rig_worker_service() -> Value {
    json!({
        "image":"docker.io/example/backend:${MYRIAD_TAG}",
        "container_name":"myriad-rig-worker",
        "command":["/app/myriad-rig-worker"],
        "user":"1000:1000",
        "read_only":true,
        "cap_drop":["ALL"],
        "security_opt":["no-new-privileges:true"],
        "tmpfs":["/tmp:size=32m,mode=1777"],
        "pids_limit":64,
        "deploy":{"resources":{"limits":{"cpus":"2.0","memory":"2G","pids":64}}},
        "healthcheck":{"test":["CMD","/usr/bin/wget","--spider","-q","http://localhost:1103/health"]},
        "environment":{"MYRIAD_PROCESS_ROLE":"rig-worker","DATABASE_URL":"${DATABASE_URL}","SERVER_HOST":"0.0.0.0","SERVER_PORT":1103,"DATA_DIR":"/app/data","CACHE_DIR":"/app/cache"},
        "volumes":["backend_data:/app/data","backend_cache:/app/cache"],
        "networks":{"default":{}}
    })
}

impl Daemon {
    /// A split installation (web and a federation worker) whose images may
    /// carry the rig worker capability. Returns the installed Compose model.
    async fn split(cut: &str, rig_capable: bool) -> (Self, Value) {
        let daemon = Self::business(cut).await;
        let root = &daemon.mock.root;
        fs::write(root.join("split-worker"), "").unwrap();
        if rig_capable {
            fs::write(root.join("rig-capable"), "").unwrap();
        }
        let mut model: Value =
            serde_json::from_slice(&fs::read(root.join("compose.yaml")).unwrap()).unwrap();
        model["services"]["backend"]["environment"] = json!({"MYRIAD_PROCESS_ROLE":"web"});
        model["services"]["federation-worker"] = json!({"image":"docker.io/example/backend:${MYRIAD_TAG}","container_name":"myriad-federation-worker","networks":{"default":{}},"volumes":[{"type":"volume","source":"backend_data","target":"/app/data","read_only":true}]});
        daemon.install(&model);
        daemon.target(&model);
        (daemon, model)
    }

    fn install(&self, model: &Value) {
        fs::write(self.mock.root.join("compose.yaml"), model.to_string()).unwrap();
    }

    /// The Compose template the target version brings.
    fn target(&self, model: &Value) {
        for variant in ["external", "bundled"] {
            fs::write(
                self.mock
                    .root
                    .join(format!("state/cache/compose-bbbbbbb-{variant}.yaml")),
                model.to_string(),
            )
            .unwrap();
        }
    }

    /// A rig worker container left by an earlier `up` of the installed version.
    fn running_rig_worker(&self) {
        fs::write(self.mock.root.join("rig-created"), "v0.5.3\n").unwrap();
        fs::write(self.mock.root.join("rig-running"), "").unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.mock.root.join(file)).unwrap_or_default()
    }

    fn installed_compose(&self) -> Value {
        serde_json::from_slice(&fs::read(self.mock.root.join("compose.yaml")).unwrap()).unwrap()
    }
}

fn declaring_rig_worker(mut model: Value) -> Value {
    model["services"]["rig-worker"] = rig_worker_service();
    model["services"]["backend"]["environment"]["MYRIAD_RIG_JOBS"] = json!("worker");
    model
}

#[tokio::test]
async fn update_without_a_rig_worker_is_the_same_whether_or_not_the_image_can_run_one() {
    let mut runs = Vec::new();
    for rig_capable in [false, true] {
        let (mut daemon, _) = Daemon::split("", rig_capable).await;
        daemon.start().await;
        let id = daemon.business_update().await;
        daemon.completed_job(&id, "succeeded").await;
        assert_eq!(daemon.status().await["current_version"], TARGET);
        // Nothing is asked of a rig worker, and none is started.
        assert!(!daemon.read("app-commands").contains("rig-worker"));
        assert!(!daemon.mock.root.join("rig-created").exists());
        assert!(
            daemon.installed_compose()["services"]
                .get("rig-worker")
                .is_none()
        );
        runs.push((
            daemon.read("events"),
            daemon
                .read("app-commands")
                .replace(daemon.mock.root.to_str().unwrap(), "<root>"),
            daemon.installed_compose(),
        ));
    }
    assert_eq!(
        runs[0].0,
        "api stop myriad-federation-worker\ncompose stop frontend backend\n"
    );
    assert!(
        runs[0]
            .1
            .contains("federation-worker backend frontend proxy")
    );
    assert_eq!(runs[0], runs[1]);
}

#[tokio::test]
async fn update_to_a_compose_declaring_the_rig_worker_starts_it_and_waits_for_its_health() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    daemon.target(&declaring_rig_worker(installed));
    let root = daemon.mock.root.clone();
    fs::write(root.join("rig-unhealthy"), "").unwrap();
    daemon.start().await;
    let id = daemon.business_update().await;
    for _ in 0..400 {
        if root.join("rig-created").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        root.join("rig-created").exists(),
        "{}",
        daemon.job(&id).await
    );
    // Web and the frontend are healthy on the target image. The update is not
    // done while the declared worker is not: several probe rounds go by.
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(daemon.job(&id).await["status"], "running");
    assert_eq!(daemon.status().await["maintenance_active"], true);
    fs::remove_file(root.join("rig-unhealthy")).unwrap();
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(daemon.status().await["current_version"], TARGET);
    assert!(
        daemon
            .read("app-commands")
            .contains("rig-worker federation-worker backend frontend proxy"),
        "{}",
        daemon.read("app-commands")
    );
    assert_eq!(daemon.read("rig-created").trim(), TARGET);
    assert!(daemon.mock.root.join("rig-running").exists());
    let after = daemon.installed_compose();
    assert_eq!(
        after["services"]["rig-worker"]["container_name"],
        "myriad-rig-worker"
    );
    assert_eq!(
        after["services"]["backend"]["environment"]["MYRIAD_RIG_JOBS"],
        "worker"
    );
}

#[tokio::test]
async fn interrupted_start_still_creates_the_declared_rig_worker() {
    // The power is cut after Compose started web and before it created the
    // rig worker. Web and the frontend are then already on the target image.
    let (mut daemon, installed) = Daemon::split("started", true).await;
    daemon.target(&declaring_rig_worker(installed));
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.wait_at_cut(&id).await;
    assert_eq!(daemon.read("app-version").trim(), TARGET);
    assert!(!daemon.mock.root.join("rig-created").exists());
    daemon.power_cut();
    fs::write(daemon.mock.root.join("cut-point"), "").unwrap();
    daemon.start().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(daemon.read("rig-created").trim(), TARGET);
    assert!(daemon.mock.root.join("rig-running").exists());
}

#[tokio::test]
async fn update_stops_the_rig_worker_before_every_other_service_and_recreates_it() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    let installed = declaring_rig_worker(installed);
    daemon.install(&installed);
    daemon.target(&installed);
    daemon.running_rig_worker();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(
        daemon.read("events"),
        "api stop myriad-rig-worker\napi stop myriad-federation-worker\ncompose stop frontend backend\n"
    );
    assert_eq!(daemon.read("rig-created").trim(), TARGET);
    assert!(daemon.mock.root.join("rig-running").exists());
}

#[tokio::test]
async fn update_stops_a_rig_worker_compose_no_longer_declares_and_leaves_it_stopped() {
    let (mut daemon, _) = Daemon::split("", true).await;
    daemon.running_rig_worker();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(
        daemon.read("events"),
        "api stop myriad-rig-worker\napi stop myriad-federation-worker\ncompose stop frontend backend\n"
    );
    assert!(!daemon.read("app-commands").contains("rig-worker"));
    assert!(!daemon.mock.root.join("rig-running").exists());
    assert_eq!(daemon.read("rig-created").trim(), "v0.5.3");
}

#[tokio::test]
async fn declaring_worker_without_the_service_is_refused_before_anything_stops() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    let mut target = installed;
    target["services"]["backend"]["environment"]["MYRIAD_RIG_JOBS"] = json!("worker");
    daemon.target(&target);
    let before = fs::read(daemon.mock.root.join("compose.yaml")).unwrap();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "failed").await;
    let job = daemon.job(&id).await.to_string();
    assert!(
        job.contains("would wait for a worker that does not exist"),
        "{job}"
    );
    assert_eq!(daemon.read("events"), "");
    assert_eq!(daemon.read("app-starts"), "");
    assert!(daemon.mock.root.join("app-running").exists());
    assert_eq!(
        fs::read(daemon.mock.root.join("compose.yaml")).unwrap(),
        before
    );
    assert_eq!(daemon.status().await["current_version"], "v0.5.3");
}

#[tokio::test]
async fn rig_worker_outside_its_contract_is_refused_before_anything_stops() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    let mut target = declaring_rig_worker(installed);
    target["services"]["rig-worker"]["environment"]["MYRIAD_MCP_GATEWAY_URL"] =
        json!("http://mcp-gateway:8080/mcp");
    daemon.target(&target);
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "failed").await;
    let job = daemon.job(&id).await.to_string();
    assert!(job.contains("outside the Guard contract"), "{job}");
    assert_eq!(daemon.read("events"), "");
    assert!(daemon.mock.root.join("app-running").exists());
}

#[tokio::test]
async fn rollback_stops_the_rig_worker_first_and_brings_back_the_old_one() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    daemon.bundled_database();
    let mut installed = declaring_rig_worker(installed);
    installed["services"]["postgres"] = daemon.installed_compose()["services"]["postgres"].clone();
    daemon.install(&installed);
    daemon.target(&installed);
    daemon.running_rig_worker();
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(daemon.read("rig-created").trim(), TARGET);
    let snapshot = daemon.job(&id).await["snapshot_id"].clone();
    let root = daemon.mock.root.clone();
    fs::write(root.join("pgdata/record"), "after upgrade").unwrap();
    fs::remove_file(root.join("events")).unwrap();

    let response = daemon
        .post("/rollback", json!({"snapshot_id":snapshot}))
        .await;
    assert!(response.status().is_success());
    let job: Value = response.json().await.unwrap();
    daemon
        .completed_job(job["job_id"].as_str().unwrap(), "succeeded")
        .await;
    assert_eq!(
        daemon.read("events"),
        "api stop myriad-rig-worker\napi stop myriad-federation-worker\ncompose stop frontend backend\n"
    );
    assert_eq!(daemon.read("pgdata/record"), "original");
    assert_eq!(daemon.status().await["current_version"], "v0.5.3");
    assert_eq!(daemon.read("rig-created").trim(), "v0.5.3");
    assert!(root.join("rig-running").exists());
}

#[tokio::test]
async fn rollback_does_not_restore_the_database_while_the_rig_worker_cannot_be_inspected() {
    let (mut daemon, installed) = Daemon::split("", true).await;
    daemon.bundled_database();
    let mut installed = declaring_rig_worker(installed);
    installed["services"]["postgres"] = daemon.installed_compose()["services"]["postgres"].clone();
    daemon.install(&installed);
    daemon.target(&installed);
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    let snapshot = daemon.job(&id).await["snapshot_id"].clone();
    let root = daemon.mock.root.clone();
    fs::write(root.join("pgdata/record"), "after upgrade").unwrap();
    fs::write(root.join("rig-inspect-refused"), "").unwrap();

    let response = daemon
        .post("/rollback", json!({"snapshot_id":snapshot}))
        .await;
    assert!(response.status().is_success());
    let job: Value = response.json().await.unwrap();
    let job = job["job_id"].as_str().unwrap();
    for _ in 0..400 {
        if daemon.job(job).await["status"] == "needs_manual" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(daemon.job(job).await["status"], "needs_manual");
    assert_eq!(daemon.status().await["maintenance_active"], true);
    // The database is as the new version left it, and the rig worker was never
    // taken for stopped.
    assert_eq!(daemon.read("pgdata/record"), "after upgrade");
    assert!(root.join("pg-running").exists());
    assert!(root.join("rig-running").exists());
    assert_eq!(daemon.status().await["current_version"], TARGET);
}

#[tokio::test]
async fn image_without_the_capability_updates_past_a_rig_worker_it_will_not_start() {
    // Nothing of the service is checked for an image that cannot run it, and
    // the declaration is one such an image does not read.
    let (mut daemon, installed) = Daemon::split("", false).await;
    let mut target = declaring_rig_worker(installed);
    let rig_worker = &mut target["services"]["rig-worker"];
    rig_worker["image"] = json!("docker.io/example/other:${MYRIAD_TAG}");
    rig_worker["user"] = json!("0:0");
    rig_worker["networks"] = json!({"foreign":{}});
    target["networks"]["foreign"] = json!({"name":"foreign-net"});
    daemon.target(&target);
    daemon.start().await;
    let id = daemon.business_update().await;
    daemon.completed_job(&id, "succeeded").await;
    assert_eq!(daemon.status().await["current_version"], TARGET);
    assert!(!daemon.read("app-commands").contains("rig-worker"));
    assert!(!daemon.mock.root.join("rig-created").exists());
}

#[tokio::test]
async fn rig_worker_a_template_brings_gets_the_installed_storage_layout() {
    let binds = json!([
        {"type":"bind","source":"./data","target":"/app/data","bind":{"create_host_path":false}},
        {"type":"bind","source":"./cache","target":"/app/cache","bind":{"create_host_path":false}}
    ]);
    let named = json!(["backend_data:/app/data", "backend_cache:/app/cache"]);
    // The installation has no rig worker and one storage layout; the template
    // that first declares the service is written for the other one.
    for installed_named in [true, false] {
        let (mut daemon, mut installed) = Daemon::split("", true).await;
        let root = daemon.mock.root.clone();
        let mut target = declaring_rig_worker(installed.clone());
        let (installed_mounts, target_mounts) = if installed_named {
            (&named, &binds)
        } else {
            (&binds, &named)
        };
        for service in ["backend", "backend-volume-init"] {
            installed["services"][service]["volumes"] = installed_mounts.clone();
        }
        for service in ["backend", "backend-volume-init", "rig-worker"] {
            target["services"][service]["volumes"] = target_mounts.clone();
        }
        if installed_named {
            target.as_object_mut().unwrap().remove("volumes");
        } else {
            installed.as_object_mut().unwrap().remove("volumes");
            installed["services"]["federation-worker"]["volumes"] = json!([
                {"type":"bind","source":"./data","target":"/app/data","read_only":true,"bind":{"create_host_path":false}}
            ]);
            for kind in ["data", "cache"] {
                fs::create_dir(root.join(kind)).unwrap();
            }
        }
        daemon.install(&installed);
        daemon.target(&target);
        daemon.start().await;
        let id = daemon.business_update().await;
        daemon.completed_job(&id, "succeeded").await;
        assert_eq!(
            daemon.status().await["current_version"],
            TARGET,
            "installed_named={installed_named}"
        );

        let after = daemon.installed_compose();
        let rig_worker = &after["services"]["rig-worker"]["volumes"];
        for (index, kind) in ["data", "cache"].iter().enumerate() {
            let mount = &rig_worker[index];
            assert_eq!(mount["target"], format!("/app/{kind}"));
            if installed_named {
                assert_eq!(mount["type"], "volume");
                assert_eq!(mount["source"], format!("backend_{kind}"));
            } else {
                assert_eq!(mount["type"], "bind");
                assert_eq!(mount["source"], format!("./{kind}"));
                assert_eq!(mount["bind"]["create_host_path"], false);
            }
        }
        assert_eq!(*rig_worker, after["services"]["backend"]["volumes"]);
        assert_eq!(
            after["volumes"].get("backend_data").is_some(),
            installed_named
        );
        assert!(daemon.read("app-commands").contains("rig-worker"));
        assert_eq!(daemon.read("rig-created").trim(), TARGET);
        assert!(root.join("rig-running").exists());
    }
}
