//! Thin wrapper over bollard for the few operations we need: pull, manifest inspect,
//! HTTP probe inside the container network.

use std::path::{Path, PathBuf};
use std::time::Duration;

use bollard::Docker;
use bollard::auth::DockerCredentials;
use bollard::query_parameters::CreateImageOptions;
use futures::StreamExt;
use tracing::{debug, warn};

use super::app_workers::{AppWorker, DeclaredWorkers, WorkerSupport, stop_grace_secs};
use crate::error::{Result, UpdaterError};

pub struct DockerClient {
    inner: Docker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectRunState {
    Absent,
    Stopped,
    Running,
}

impl DockerClient {
    pub async fn connect() -> Result<Self> {
        // Honor DOCKER_HOST so production can use the guarded TCP endpoint. The local-only
        // constructor always selects /var/run/docker.sock and silently bypasses this setting.
        let docker = Docker::connect_with_defaults()
            .map_err(|e| UpdaterError::Docker(format!("connect: {e}")))?;
        // Cheap liveness check.
        docker
            .ping()
            .await
            .map_err(|e| UpdaterError::Docker(format!("ping: {e}")))?;
        Ok(Self { inner: docker })
    }

    #[cfg(test)]
    pub(crate) fn from_raw(inner: Docker) -> Self {
        Self { inner }
    }

    pub fn raw(&self) -> &Docker {
        &self.inner
    }

    pub async fn image_id(&self, image: &str) -> Result<String> {
        self.inner
            .inspect_image(image)
            .await
            .map_err(|error| UpdaterError::Docker(format!("inspect image {image}: {error}")))?
            .id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| UpdaterError::Docker(format!("image {image} has no content identity")))
    }

    /// The container's actual image and local healthcheck are execution evidence.
    /// Config.Image (a mutable tag) and public-page text are not.
    pub async fn container_ready(&self, name: &str, image_id: &str) -> Result<bool> {
        let info = self
            .inner
            .inspect_container(name, None)
            .await
            .map_err(|error| UpdaterError::Docker(format!("inspect {name}: {error}")))?;
        let state = info.state.as_ref();
        Ok(info.image.as_deref() == Some(image_id)
            && state.and_then(|s| s.running) == Some(true)
            && state
                .and_then(|s| s.health.as_ref())
                .and_then(|h| h.status.as_ref())
                .is_some_and(|s| s.to_string() == "healthy"))
    }

    /// Pull an image, streaming progress lines. Returns the resolved digest of the pulled image
    /// (read from `inspect` post-pull).
    pub async fn pull(&self, image_ref: &str, creds: Option<DockerCredentials>) -> Result<String> {
        let (image, tag) = parse_image_ref(image_ref);
        let opts = CreateImageOptions {
            from_image: Some(image.clone()),
            tag: Some(tag.clone()),
            ..Default::default()
        };
        let mut stream = self.inner.create_image(Some(opts), None, creds);
        while let Some(item) = stream.next().await {
            match item {
                Ok(info) => {
                    if let Some(status) = info.status {
                        debug!(image = %image_ref, %status, "pull progress");
                    }
                    if let Some(err) = info.error_detail {
                        let msg = err.message.unwrap_or_default();
                        return Err(UpdaterError::Docker(format!("pull {image_ref}: {msg}")));
                    }
                }
                Err(e) => return Err(UpdaterError::Docker(format!("pull stream: {e}"))),
            }
        }
        // Resolve digest via inspect.
        let inspect = self
            .inner
            .inspect_image(image_ref)
            .await
            .map_err(|e| UpdaterError::Docker(format!("inspect {image_ref}: {e}")))?;
        let digest = inspect
            .repo_digests
            .as_ref()
            .and_then(|v| v.first())
            .and_then(|s| s.split_once('@').map(|(_, d)| d.to_string()))
            .or(inspect.id)
            .ok_or_else(|| {
                UpdaterError::Docker(format!("could not determine digest for {image_ref}"))
            })?;
        Ok(digest)
    }

    /// Probe an HTTP endpoint directly from the updater on the compose network.
    ///
    /// Deliberately do not fall back to Docker exec or a one-shot probe container. Keeping
    /// health checks on the network path removes the updater's need for Docker exec and avoids
    /// granting generic container-create permission merely for diagnostics.
    pub async fn http_probe(&self, target: &str, timeout: Duration) -> Result<(u16, String)> {
        direct_http_probe(target, timeout).await
    }

    /// Image reference the container was created with (e.g. `repo:dev-abc1234`).
    pub async fn container_image_ref(&self, name: &str) -> Result<String> {
        let info = self
            .inner
            .inspect_container(name, None)
            .await
            .map_err(|e| UpdaterError::Docker(format!("inspect {name}: {e}")))?;
        Ok(info.config.and_then(|c| c.image).unwrap_or_default())
    }

    /// Inspect a container by name and return whether it is running.
    ///
    /// A 404 is "not running". Any other inspect error is an error — it is not
    /// evidence that the container has stopped.
    pub async fn is_running(&self, name: &str) -> Result<bool> {
        match self.inspect_run_state(name).await? {
            InspectRunState::Running => Ok(true),
            InspectRunState::Absent | InspectRunState::Stopped => Ok(false),
        }
    }

    async fn inspect_run_state(&self, name: &str) -> Result<InspectRunState> {
        match self.inner.inspect_container(name, None).await {
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(InspectRunState::Absent),
            Err(e) => Err(UpdaterError::Docker(format!("inspect {name}: {e}"))),
            Ok(info) => match info.state.as_ref().and_then(|s| s.running) {
                Some(true) => Ok(InspectRunState::Running),
                Some(false) => Ok(InspectRunState::Stopped),
                None => Err(UpdaterError::Docker(format!(
                    "inspect {name}: running state unavailable"
                ))),
            },
        }
    }

    /// Stop a container by name; escalate to kill if still running.
    /// Used before pgdata restore so bind mounts are fully released.
    ///
    /// Missing containers (inspect 404) are already stopped. Inspect, stop, or
    /// kill failures are errors — never treated as "already stopped".
    pub async fn force_stop_container(&self, name: &str) -> Result<()> {
        use bollard::query_parameters::{KillContainerOptionsBuilder, StopContainerOptionsBuilder};
        match self.inspect_run_state(name).await? {
            InspectRunState::Absent | InspectRunState::Stopped => return Ok(()),
            InspectRunState::Running => {}
        }
        let stop_opts = StopContainerOptionsBuilder::default()
            .t(stop_grace_secs(name))
            .build();
        if let Err(e) = self.inner.stop_container(name, Some(stop_opts)).await {
            warn!(%name, err = %e, "docker stop failed; trying kill");
        }
        for _ in 0..10 {
            match self.inspect_run_state(name).await? {
                InspectRunState::Absent | InspectRunState::Stopped => return Ok(()),
                InspectRunState::Running => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
        let kill_opts = KillContainerOptionsBuilder::default()
            .signal("SIGKILL")
            .build();
        self.inner
            .kill_container(name, Some(kill_opts))
            .await
            .map_err(|e| UpdaterError::Docker(format!("kill {name}: {e}")))?;
        match self.inspect_run_state(name).await? {
            InspectRunState::Absent | InspectRunState::Stopped => Ok(()),
            InspectRunState::Running => Err(UpdaterError::Precondition(format!(
                "{name} is still running after kill; database restore forbidden"
            ))),
        }
    }

    /// Prove every known postgres container name is stopped before PGDATA restore.
    /// A failure to inspect or stop any name aborts restore — 404 on a name is OK.
    pub async fn stop_postgres_for_restore(&self) -> Result<()> {
        for name in ["myriad-postgres", "postgres"] {
            self.force_stop_container(name).await?;
        }
        Ok(())
    }

    /// Prove every known database writer is stopped before snapshot restore:
    /// the workers in their stop order, then web.
    pub async fn stop_app_writers_for_restore(&self) -> Result<()> {
        for name in AppWorker::STOP_ORDER
            .map(AppWorker::container)
            .into_iter()
            .chain(["myriad-backend", "backend"])
        {
            self.force_stop_container(name).await?;
        }
        Ok(())
    }

    pub async fn ping(&self) -> Result<()> {
        self.inner
            .ping()
            .await
            .map(|_| ())
            .map_err(|e| UpdaterError::Docker(format!("ping: {e}")))?;
        Ok(())
    }

    /// Map a path visible inside the updater container back to the bind source path expected by
    /// the host daemon. Docker Compose needs this as `--project-directory`; otherwise relative
    /// binds would be resolved to `/host/compose/...`, which exists only inside this container.
    pub async fn resolve_host_bind_source(&self, container_path: &Path) -> Result<PathBuf> {
        let container_id = current_container_id()?;
        let info = self
            .inner
            .inspect_container(&container_id, None)
            .await
            .map_err(|e| UpdaterError::Docker(format!("inspect current updater container: {e}")))?;

        let mut best: Option<(usize, PathBuf)> = None;
        for mount in info.mounts.unwrap_or_default() {
            let (Some(source), Some(destination)) = (mount.source, mount.destination) else {
                continue;
            };
            let destination = PathBuf::from(destination);
            if !container_path.starts_with(&destination) {
                continue;
            }
            let relative = container_path
                .strip_prefix(&destination)
                .unwrap_or_else(|_| Path::new(""));
            let score = destination.as_os_str().len();
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, PathBuf::from(source).join(relative)));
            }
        }

        best.map(|(_, source)| source).ok_or_else(|| {
            UpdaterError::Precondition(format!(
                "could not map container path {} to a host bind source",
                container_path.display()
            ))
        })
    }

    /// Create an additional tag for an already-local image (does not pull).
    /// Used to pin last-known-good backend/frontend images so casual
    /// `docker image prune` does not remove the only rollback target.
    pub async fn tag_image(
        &self,
        source_ref: &str,
        target_repo: &str,
        target_tag: &str,
    ) -> Result<()> {
        use bollard::query_parameters::TagImageOptionsBuilder;
        let opts = TagImageOptionsBuilder::default()
            .repo(target_repo)
            .tag(target_tag)
            .build();
        self.inner
            .tag_image(source_ref, Some(opts))
            .await
            .map_err(|e| {
                UpdaterError::Docker(format!(
                    "tag {source_ref} → {target_repo}:{target_tag}: {e}"
                ))
            })?;
        Ok(())
    }

    async fn worker_names(&self) -> Result<Vec<String>> {
        // Guard denies missing inspect requests; inventory distinguishes absence.
        let options = bollard::query_parameters::ListContainersOptionsBuilder::default()
            .all(true)
            .build();
        let containers = self
            .inner
            .list_containers(Some(options))
            .await
            .map_err(|error| UpdaterError::Docker(format!("list workers: {error}")))?;
        Ok(containers
            .into_iter()
            .flat_map(|container| container.names.unwrap_or_default())
            .map(|name| name.trim_start_matches('/').to_owned())
            .collect())
    }

    /// Also stops a writer removed from the host Compose file.
    pub(crate) async fn stop_worker(&self, worker: AppWorker) -> Result<()> {
        let name = worker.container();
        if !self.worker_names().await?.iter().any(|found| found == name) {
            return Ok(());
        }
        // force_stop_container already verifies the terminal state after stop/kill.
        self.force_stop_container(name).await
    }

    pub async fn worker_support(&self, image: &str) -> Result<WorkerSupport> {
        let info =
            self.inner.inspect_image(image).await.map_err(|error| {
                UpdaterError::Docker(format!("inspect worker capability: {error}"))
            })?;
        let labels = info
            .config
            .and_then(|config| config.labels)
            .unwrap_or_default();
        Ok(WorkerSupport::from_labels(&labels))
    }

    /// Whether every worker that has to run beside the running web backend is
    /// on its image and healthy, and no other worker is running.
    ///
    /// Federation and persona have to run wherever the backend image supports
    /// them. The rig worker has to run only where `declared` says the Compose
    /// in force has its service and the image supports it: a capability label
    /// alone does not require it, and a declared worker with no container yet
    /// is not healthy. A worker that does not have to run must not be running,
    /// which is what keeps it stopped beside an image that cannot run it.
    pub async fn workers_healthy(&self, declared: DeclaredWorkers) -> Result<bool> {
        let backend = self
            .inner
            .inspect_container("myriad-backend", None)
            .await
            .map_err(|error| UpdaterError::Docker(format!("inspect backend role: {error}")))?;
        let image = backend
            .image
            .ok_or_else(|| UpdaterError::Docker("backend image identity missing".into()))?;
        let web = backend
            .config
            .as_ref()
            .and_then(|config| config.env.as_ref())
            .is_some_and(|env| env.iter().any(|value| value == "MYRIAD_PROCESS_ROLE=web"));
        let support = if web {
            self.worker_support(&image).await?
        } else {
            WorkerSupport::default()
        };
        let names = self.worker_names().await?;
        for role in AppWorker::ALL {
            let expected = support.expects(role, declared);
            let name = role.container();
            if !names.iter().any(|found| found == name) {
                if expected {
                    return Ok(false);
                }
                continue;
            }
            let worker = self
                .inner
                .inspect_container(name, None)
                .await
                .map_err(|error| {
                    UpdaterError::Docker(format!("inspect {}: {error}", role.service()))
                })?;
            let state = worker.state;
            if !expected {
                if state.and_then(|state| state.running) == Some(true) {
                    return Ok(false);
                }
                continue;
            }
            if worker.image.as_deref() != Some(image.as_str()) {
                return Ok(false);
            }
            let Some(state) = state else {
                return Ok(false);
            };
            let healthy = if state.running == Some(true) {
                state
                    .health
                    .as_ref()
                    .and_then(|health| health.status.as_ref())
                    .is_some_and(|status| status.to_string().eq_ignore_ascii_case("healthy"))
            } else {
                // Federation can exit normally when its application gate is closed.
                role == AppWorker::Federation && state.exit_code == Some(0)
            };
            if !healthy {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// True if the named image ref exists locally (inspect succeeds).
    pub async fn image_exists_local(&self, image_ref: &str) -> bool {
        self.inner.inspect_image(image_ref).await.is_ok()
    }
}

/// Split "registry/image:tag" into (image_without_tag, tag).
/// Falls back to tag = "latest" if absent; release preflight rejects latest for managed components.
fn parse_image_ref(s: &str) -> (String, String) {
    // We must avoid splitting on ":" inside the registry port (e.g. "host:5000/img:tag").
    // Strategy: split off everything after the last '/' first.
    let (prefix, last) = match s.rsplit_once('/') {
        Some((a, b)) => (Some(a), b),
        None => (None, s),
    };
    let (img_name, tag) = match last.split_once(':') {
        Some((n, t)) => (n.to_string(), t.to_string()),
        None => (last.to_string(), "latest".to_string()),
    };
    let full_image = match prefix {
        Some(p) => format!("{p}/{img_name}"),
        None => img_name,
    };
    (full_image, tag)
}

fn current_container_id() -> Result<String> {
    let hostname = match std::env::var("HOSTNAME") {
        Ok(value) => value,
        Err(_) => std::fs::read_to_string("/etc/hostname")?,
    };
    let hostname = hostname.trim();
    if hostname.is_empty() {
        return Err(UpdaterError::Precondition(
            "cannot determine current updater container id".into(),
        ));
    }
    Ok(hostname.to_string())
}

/// Direct HTTP probe from the updater process (same Docker network as backend/frontend).
async fn direct_http_probe(target: &str, timeout: Duration) -> Result<(u16, String)> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(5)))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|e| UpdaterError::Docker(format!("probe client: {e}")))?;
    let resp = client
        .get(target)
        .send()
        .await
        .map_err(|e| UpdaterError::Docker(format!("probe GET {target}: {e}")))?;
    let code = resp.status().as_u16();
    let mut body = resp
        .text()
        .await
        .map_err(|e| UpdaterError::Docker(format!("probe body: {e}")))?;
    if body.len() > 8192 {
        body.truncate(8192);
    }
    Ok((code, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_image_basic() {
        assert_eq!(
            parse_image_ref("docker.io/foo/bar:v1.2.3"),
            ("docker.io/foo/bar".to_string(), "v1.2.3".to_string())
        );
    }

    #[test]
    fn parse_image_with_registry_port() {
        assert_eq!(
            parse_image_ref("host:5000/foo/bar:v1"),
            ("host:5000/foo/bar".to_string(), "v1".to_string())
        );
    }

    #[test]
    fn parse_image_no_tag() {
        assert_eq!(
            parse_image_ref("alpine"),
            ("alpine".to_string(), "latest".to_string())
        );
    }
}

#[cfg(test)]
mod worker_presence_tests {
    use super::*;
    /// A Compose that declares no optional worker.
    const NO_OPTIONAL: DeclaredWorkers = DeclaredWorkers { rig: false };
    #[tokio::test]
    async fn readiness_uses_actual_image_and_local_health_not_config_tag() {
        use std::future::IntoFuture;
        let current = std::sync::Arc::new(std::sync::Mutex::new(serde_json::json!({
            "Image": "sha256:selected",
            "Config": {"Image": "repo:v0.5.30"},
            "State": {"Running": true, "Health": {"Status": "healthy"}}
        })));
        let response = current.clone();
        let app = axum::Router::new().fallback(move || {
            let value = response.lock().unwrap().clone();
            async move { axum::Json(value) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(
            client
                .container_ready("frontend", "sha256:selected")
                .await
                .unwrap()
        );
        assert!(
            !client
                .container_ready("frontend", "sha256:other")
                .await
                .unwrap()
        );
        current.lock().unwrap()["State"]["Health"]["Status"] = serde_json::json!("starting");
        assert!(
            !client
                .container_ready("frontend", "sha256:selected")
                .await
                .unwrap()
        );
        current.lock().unwrap()["State"] = serde_json::json!({"Running": true});
        assert!(
            !client
                .container_ready("frontend", "sha256:selected")
                .await
                .unwrap()
        );
        server.abort();
    }
    use axum::{
        Json, Router,
        extract::State,
        http::{StatusCode, Uri},
        response::IntoResponse,
    };
    use std::future::IntoFuture;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[tokio::test]
    async fn absence_is_safe_but_guard_inspection_failure_blocks_restore() {
        let present = Arc::new(AtomicBool::new(false));
        async fn fake_guard(State(present): State<Arc<AtomicBool>>, uri: Uri) -> impl IntoResponse {
            if uri.path().ends_with("/containers/json") {
                let containers = if present.load(Ordering::Acquire) {
                    serde_json::json!([{"Id":"worker", "Names":["/myriad-federation-worker"]}])
                } else {
                    serde_json::json!([])
                };
                (StatusCode::OK, Json(containers))
            } else {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({"message":"container authorization failed"})),
                )
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(
            axum::serve(
                listener,
                Router::new()
                    .fallback(fake_guard)
                    .with_state(present.clone()),
            )
            .into_future(),
        );
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(client.stop_worker(AppWorker::Federation).await.is_ok());
        present.store(true, Ordering::Release);
        assert!(client.stop_worker(AppWorker::Federation).await.is_err());
        server.abort();
    }
    #[tokio::test]
    async fn worker_health_requires_the_running_backend_image_and_capability() {
        use std::sync::Mutex;
        #[derive(Clone)]
        struct Case {
            capable: bool,
            present: bool,
            matching: bool,
            healthy: bool,
            web: bool,
            running: bool,
            exit_code: i64,
        }
        let state = Arc::new(Mutex::new(Case {
            capable: true,
            present: true,
            matching: true,
            healthy: true,
            web: true,
            running: true,
            exit_code: 0,
        }));
        async fn fake_guard(
            State(state): State<Arc<Mutex<Case>>>,
            uri: Uri,
        ) -> Json<serde_json::Value> {
            let case = state.lock().unwrap().clone();
            let path = uri.path();
            let value = if path.ends_with("/containers/json") {
                if case.present {
                    serde_json::json!([{"Id":"worker","Names":["/myriad-federation-worker"]}])
                } else {
                    serde_json::json!([])
                }
            } else if path.ends_with("/containers/myriad-backend/json") {
                serde_json::json!({"Image":"sha256:backend", "Config":{"Env": if case.web {vec!["MYRIAD_PROCESS_ROLE=web"]} else {vec![]}}})
            } else if path.ends_with("/containers/myriad-federation-worker/json") {
                serde_json::json!({"Image": if case.matching {"sha256:backend"} else {"sha256:previous"},
                    "State":{"Running":case.running,"ExitCode":case.exit_code,"Health":{"Status": if case.healthy {"healthy"} else {"unhealthy"}}}})
            } else {
                serde_json::json!({"Config":{"Labels":{"io.myriad.runtime.federation-worker": if case.capable {"1"} else {""}}}})
            };
            Json(value)
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(
            axum::serve(
                listener,
                Router::new().fallback(fake_guard).with_state(state.clone()),
            )
            .into_future(),
        );
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().running = false;
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().exit_code = 1;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().running = true;
        state.lock().unwrap().exit_code = 0;
        state.lock().unwrap().matching = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().matching = true;
        state.lock().unwrap().healthy = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().present = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().capable = false;
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().present = true;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().web = false;
        state.lock().unwrap().capable = true;
        state.lock().unwrap().present = false;
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        server.abort();
    }
    #[tokio::test]
    async fn persona_absence_is_safe_but_guard_inspection_failure_blocks_restore() {
        let present = Arc::new(AtomicBool::new(false));
        async fn fake_guard(State(present): State<Arc<AtomicBool>>, uri: Uri) -> impl IntoResponse {
            if uri.path().ends_with("/containers/json") {
                let containers = if present.load(Ordering::Acquire) {
                    serde_json::json!([{"Id":"worker", "Names":["/myriad-persona-worker"]}])
                } else {
                    serde_json::json!([])
                };
                (StatusCode::OK, Json(containers))
            } else {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({"message":"container authorization failed"})),
                )
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(
            axum::serve(
                listener,
                Router::new()
                    .fallback(fake_guard)
                    .with_state(present.clone()),
            )
            .into_future(),
        );
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(client.stop_worker(AppWorker::Persona).await.is_ok());
        present.store(true, Ordering::Release);
        assert!(client.stop_worker(AppWorker::Persona).await.is_err());
        server.abort();
    }
    #[tokio::test]
    async fn persona_worker_health_requires_the_running_backend_image_and_capability() {
        use std::sync::Mutex;
        #[derive(Clone)]
        struct Case {
            capable: bool,
            present: bool,
            matching: bool,
            healthy: bool,
            web: bool,
        }
        let state = Arc::new(Mutex::new(Case {
            capable: true,
            present: true,
            matching: true,
            healthy: true,
            web: true,
        }));
        async fn fake_guard(
            State(state): State<Arc<Mutex<Case>>>,
            uri: Uri,
        ) -> Json<serde_json::Value> {
            let case = state.lock().unwrap().clone();
            let path = uri.path();
            let value = if path.ends_with("/containers/json") {
                if case.present {
                    serde_json::json!([{"Id":"worker","Names":["/myriad-persona-worker"]}])
                } else {
                    serde_json::json!([])
                }
            } else if path.ends_with("/containers/myriad-backend/json") {
                serde_json::json!({"Image":"sha256:backend", "Config":{"Env": if case.web {vec!["MYRIAD_PROCESS_ROLE=web"]} else {vec![]}}})
            } else if path.ends_with("/containers/myriad-persona-worker/json") {
                serde_json::json!({"Image": if case.matching {"sha256:backend"} else {"sha256:previous"},
                    "State":{"Running":true,"Health":{"Status": if case.healthy {"healthy"} else {"unhealthy"}}}})
            } else {
                serde_json::json!({"Config":{"Labels":{"io.myriad.runtime.persona-worker": if case.capable {"1"} else {""}}}})
            };
            Json(value)
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(
            axum::serve(
                listener,
                Router::new().fallback(fake_guard).with_state(state.clone()),
            )
            .into_future(),
        );
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().matching = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().matching = true;
        state.lock().unwrap().healthy = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().present = false;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().capable = false;
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().present = true;
        assert!(!client.workers_healthy(NO_OPTIONAL).await.unwrap());
        state.lock().unwrap().web = false;
        state.lock().unwrap().capable = true;
        state.lock().unwrap().present = false;
        assert!(client.workers_healthy(NO_OPTIONAL).await.unwrap());
        server.abort();
    }

    #[tokio::test]
    async fn force_stop_treats_inspect_404_as_already_stopped() {
        async fn fake_guard(_uri: Uri) -> impl IntoResponse {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"message": "no such container"})),
            )
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server =
            tokio::spawn(axum::serve(listener, Router::new().fallback(fake_guard)).into_future());
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        client
            .force_stop_container("missing")
            .await
            .expect("404 is already stopped");
        client
            .stop_postgres_for_restore()
            .await
            .expect("both postgres names 404 is stopped");
        server.abort();
    }

    #[tokio::test]
    async fn force_stop_does_not_treat_inspect_failure_as_stopped() {
        async fn fake_guard(_uri: Uri) -> impl IntoResponse {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"message": "daemon unavailable"})),
            )
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server =
            tokio::spawn(axum::serve(listener, Router::new().fallback(fake_guard)).into_future());
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        let err = client
            .force_stop_container("myriad-postgres")
            .await
            .expect_err("inspect 500 is not already-stopped");
        assert!(
            err.to_string().contains("inspect"),
            "expected inspect error, got {err}"
        );
        let err = client
            .stop_postgres_for_restore()
            .await
            .expect_err("postgres restore stop must fail closed");
        assert!(
            err.to_string().contains("inspect"),
            "expected inspect error, got {err}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn force_stop_does_not_treat_forbidden_inspect_as_stopped() {
        async fn fake_guard() -> impl IntoResponse {
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({"message": "container authorization failed"})),
            )
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server =
            tokio::spawn(axum::serve(listener, Router::new().fallback(fake_guard)).into_future());
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        assert!(
            client
                .force_stop_container("myriad-postgres")
                .await
                .is_err(),
            "403 inspect must not continue as already-stopped"
        );
        server.abort();
    }
}

#[cfg(test)]
mod rig_worker_lifecycle_tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{Method, StatusCode, Uri},
        response::{IntoResponse, Response},
    };
    use std::collections::BTreeMap;
    use std::future::IntoFuture;
    use std::sync::{Arc, Mutex};

    const BACKEND_IMAGE: &str = "sha256:backend";
    const DECLARED: DeclaredWorkers = DeclaredWorkers { rig: true };
    const UNDECLARED: DeclaredWorkers = DeclaredWorkers { rig: false };

    #[derive(Clone)]
    struct Container {
        image: &'static str,
        running: bool,
        healthy: bool,
        /// What the Guard answers an inspect with, when it is not the container.
        inspect_refused: Option<StatusCode>,
    }

    impl Container {
        fn healthy() -> Self {
            Self {
                image: BACKEND_IMAGE,
                running: true,
                healthy: true,
                inspect_refused: None,
            }
        }
    }

    /// The Guard as the updater sees it: an inventory, inspects that are 404
    /// for a missing container, and stops that take effect and are recorded.
    #[derive(Default)]
    struct Fleet {
        backend_is_web: bool,
        capabilities: Vec<&'static str>,
        containers: BTreeMap<&'static str, Container>,
        stops: Vec<String>,
    }

    impl Fleet {
        /// Web on an image that can run every worker, with the two workers the
        /// split topology requires up and healthy.
        fn split(rig_capability: bool) -> Self {
            let mut capabilities = vec!["federation-worker", "persona-worker"];
            if rig_capability {
                capabilities.push("rig-worker");
            }
            Self {
                backend_is_web: true,
                capabilities,
                containers: [
                    ("myriad-backend", Container::healthy()),
                    ("myriad-federation-worker", Container::healthy()),
                    ("myriad-persona-worker", Container::healthy()),
                ]
                .into(),
                stops: Vec::new(),
            }
        }
    }

    type Shared = Arc<Mutex<Fleet>>;

    async fn guard(State(fleet): State<Shared>, method: Method, uri: Uri) -> Response {
        let mut fleet = fleet.lock().unwrap();
        let segments: Vec<&str> = uri.path().split('/').filter(|s| !s.is_empty()).collect();
        let missing = || {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"message": "container does not exist"})),
            )
                .into_response()
        };
        match segments.as_slice() {
            [.., "containers", "json"] => {
                let listed: Vec<_> = fleet
                    .containers
                    .keys()
                    .map(|name| serde_json::json!({"Id": name, "Names": [format!("/{name}")]}))
                    .collect();
                Json(listed).into_response()
            }
            [.., "containers", name, "json"] => {
                let Some(container) = fleet.containers.get(name) else {
                    return missing();
                };
                if let Some(status) = container.inspect_refused {
                    return (
                        status,
                        Json(serde_json::json!({"message": "container authorization failed"})),
                    )
                        .into_response();
                }
                let env: &[&str] = if *name == "myriad-backend" && fleet.backend_is_web {
                    &["MYRIAD_PROCESS_ROLE=web"]
                } else {
                    &[]
                };
                Json(serde_json::json!({
                    "Image": container.image,
                    "Config": {"Env": env},
                    "State": {"Running": container.running, "ExitCode": 0, "Health": {
                        "Status": if container.healthy { "healthy" } else { "unhealthy" }
                    }}
                }))
                .into_response()
            }
            [.., "containers", name, "stop" | "kill"] if method == Method::POST => {
                let call = format!("{name} {}", uri.query().unwrap_or_default());
                fleet.stops.push(call);
                let Some((_, container)) = fleet
                    .containers
                    .iter_mut()
                    .find(|(found, _)| **found == *name)
                else {
                    return missing();
                };
                container.running = false;
                StatusCode::NO_CONTENT.into_response()
            }
            [.., "images", _, "json"] => {
                let labels: serde_json::Map<_, _> = fleet
                    .capabilities
                    .iter()
                    .map(|role| (format!("io.myriad.runtime.{role}"), "1".into()))
                    .collect();
                Json(serde_json::json!({"Config": {"Labels": labels}})).into_response()
            }
            _ => (StatusCode::FORBIDDEN, format!("unexpected {method} {uri}")).into_response(),
        }
    }

    async fn connect(fleet: Fleet) -> (DockerClient, Shared) {
        let fleet = Arc::new(Mutex::new(fleet));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(
            axum::serve(
                listener,
                Router::new().fallback(guard).with_state(fleet.clone()),
            )
            .into_future(),
        );
        let client = DockerClient {
            inner: Docker::connect_with_http(&address, 2, bollard::API_DEFAULT_VERSION).unwrap(),
        };
        (client, fleet)
    }

    fn set_rig_worker(fleet: &Shared, container: Option<Container>) {
        let mut fleet = fleet.lock().unwrap();
        match container {
            Some(container) => fleet.containers.insert("myriad-rig-worker", container),
            None => fleet.containers.remove("myriad-rig-worker"),
        };
    }

    #[tokio::test]
    async fn rig_worker_must_run_where_compose_declares_it_and_nowhere_else() {
        let (client, fleet) = connect(Fleet::split(true)).await;

        // No container. Fine where nothing declares the service, although the
        // image carries the capability; not ready where the Compose declares it.
        assert!(client.workers_healthy(UNDECLARED).await.unwrap());
        assert!(!client.workers_healthy(DECLARED).await.unwrap());

        // A healthy container on the backend's image.
        set_rig_worker(&fleet, Some(Container::healthy()));
        assert!(client.workers_healthy(DECLARED).await.unwrap());
        // Undeclared, it must not be running: nothing manages what it runs.
        assert!(!client.workers_healthy(UNDECLARED).await.unwrap());

        // Stopped: what an update leaves of a worker Compose no longer declares.
        set_rig_worker(
            &fleet,
            Some(Container {
                running: false,
                ..Container::healthy()
            }),
        );
        assert!(client.workers_healthy(UNDECLARED).await.unwrap());
        assert!(!client.workers_healthy(DECLARED).await.unwrap());

        // Declared, it has to be the backend's image, and healthy.
        set_rig_worker(
            &fleet,
            Some(Container {
                image: "sha256:previous",
                ..Container::healthy()
            }),
        );
        assert!(!client.workers_healthy(DECLARED).await.unwrap());
        set_rig_worker(
            &fleet,
            Some(Container {
                healthy: false,
                ..Container::healthy()
            }),
        );
        assert!(!client.workers_healthy(DECLARED).await.unwrap());

        // An inspect the Guard refuses is an error, not an answer.
        set_rig_worker(
            &fleet,
            Some(Container {
                inspect_refused: Some(StatusCode::FORBIDDEN),
                ..Container::healthy()
            }),
        );
        assert!(client.workers_healthy(DECLARED).await.is_err());
        assert!(client.workers_healthy(UNDECLARED).await.is_err());
    }

    #[tokio::test]
    async fn declaring_the_rig_worker_leaves_the_other_workers_as_required_as_before() {
        for declared in [DECLARED, UNDECLARED] {
            let (client, fleet) = connect(Fleet::split(true)).await;
            if declared.rig {
                set_rig_worker(&fleet, Some(Container::healthy()));
            }
            assert!(client.workers_healthy(declared).await.unwrap());
            fleet
                .lock()
                .unwrap()
                .containers
                .remove("myriad-persona-worker");
            assert!(!client.workers_healthy(declared).await.unwrap());
        }
    }

    #[tokio::test]
    async fn a_rig_worker_running_beside_an_image_that_cannot_run_it_is_unhealthy() {
        let (client, fleet) = connect(Fleet::split(false)).await;
        // Absent or stopped is what such an image wants, declared or not.
        for declared in [DECLARED, UNDECLARED] {
            set_rig_worker(&fleet, None);
            assert!(client.workers_healthy(declared).await.unwrap());
            set_rig_worker(
                &fleet,
                Some(Container {
                    running: false,
                    ..Container::healthy()
                }),
            );
            assert!(client.workers_healthy(declared).await.unwrap());
            set_rig_worker(&fleet, Some(Container::healthy()));
            assert!(!client.workers_healthy(declared).await.unwrap());
        }

        // The same beside a backend that is not a web role at all.
        let (client, fleet) = connect(Fleet {
            containers: [("myriad-backend", Container::healthy())].into(),
            capabilities: vec!["federation-worker", "persona-worker", "rig-worker"],
            ..Fleet::default()
        })
        .await;
        assert!(client.workers_healthy(DECLARED).await.unwrap());
        set_rig_worker(&fleet, Some(Container::healthy()));
        assert!(!client.workers_healthy(DECLARED).await.unwrap());
    }

    #[tokio::test]
    async fn stopping_the_rig_worker_reaches_a_container_compose_no_longer_declares() {
        // The stop goes by container name and reads no Compose.
        let (client, fleet) = connect(Fleet::split(true)).await;
        client.stop_worker(AppWorker::Rig).await.unwrap();
        assert!(fleet.lock().unwrap().stops.is_empty());

        set_rig_worker(&fleet, Some(Container::healthy()));
        client.stop_worker(AppWorker::Rig).await.unwrap();
        {
            let fleet = fleet.lock().unwrap();
            assert_eq!(fleet.stops, ["myriad-rig-worker t=30"]);
            assert!(!fleet.containers["myriad-rig-worker"].running);
        }

        set_rig_worker(
            &fleet,
            Some(Container {
                inspect_refused: Some(StatusCode::FORBIDDEN),
                ..Container::healthy()
            }),
        );
        assert!(client.stop_worker(AppWorker::Rig).await.is_err());
        assert_eq!(fleet.lock().unwrap().stops.len(), 1);
    }

    #[tokio::test]
    async fn restore_proves_the_rig_worker_stopped_before_every_other_writer() {
        let (client, fleet) = connect(Fleet::split(true)).await;
        set_rig_worker(&fleet, Some(Container::healthy()));
        client.stop_app_writers_for_restore().await.unwrap();
        {
            let fleet = fleet.lock().unwrap();
            assert_eq!(
                fleet.stops,
                [
                    "myriad-rig-worker t=30",
                    "myriad-federation-worker t=15",
                    "myriad-persona-worker t=45",
                    "myriad-backend t=15",
                ]
            );
            assert!(
                fleet
                    .containers
                    .values()
                    .all(|container| !container.running)
            );
        }

        // Without a rig worker the proof is the same as for the other writers.
        let (client, fleet) = connect(Fleet::split(true)).await;
        client.stop_app_writers_for_restore().await.unwrap();
        assert_eq!(
            fleet.lock().unwrap().stops,
            [
                "myriad-federation-worker t=15",
                "myriad-persona-worker t=45",
                "myriad-backend t=15",
            ]
        );
    }

    #[tokio::test]
    async fn restore_is_blocked_when_the_rig_worker_cannot_be_inspected() {
        for status in [StatusCode::FORBIDDEN, StatusCode::INTERNAL_SERVER_ERROR] {
            let (client, fleet) = connect(Fleet::split(true)).await;
            set_rig_worker(
                &fleet,
                Some(Container {
                    inspect_refused: Some(status),
                    ..Container::healthy()
                }),
            );
            let error = client
                .stop_app_writers_for_restore()
                .await
                .expect_err("an unreadable rig worker is not a stopped one");
            assert!(
                error.to_string().contains("inspect myriad-rig-worker"),
                "{error}"
            );
            // It is first in line, so nothing else was touched.
            assert!(fleet.lock().unwrap().stops.is_empty());
        }
    }
}
