//! The backend image's worker roles as the updater manages them: which ones an
//! image can run, which ones the Compose in force asks for, and the order they
//! are stopped in.

use std::collections::HashMap;

/// A backend-image process that runs beside web in a container of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppWorker {
    Federation,
    Persona,
    Rig,
}

impl AppWorker {
    pub(crate) const ALL: [Self; 3] = [Self::Federation, Self::Persona, Self::Rig];

    /// The rig worker stops first. A job that a stopping persona worker or web
    /// puts back is taken up by a rig worker still running, which would start
    /// a paid call just before being stopped itself.
    pub(crate) const STOP_ORDER: [Self; 3] = [Self::Rig, Self::Federation, Self::Persona];

    pub(crate) const fn service(self) -> &'static str {
        match self {
            Self::Federation => "federation-worker",
            Self::Persona => "persona-worker",
            Self::Rig => super::rig_worker::SERVICE,
        }
    }

    /// The fixed `container_name` of the service.
    pub(crate) const fn container(self) -> &'static str {
        match self {
            Self::Federation => "myriad-federation-worker",
            Self::Persona => "myriad-persona-worker",
            Self::Rig => super::rig_worker::CONTAINER,
        }
    }

    pub(crate) fn from_service(service: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|worker| worker.service() == service)
    }

    fn from_container(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|worker| worker.container() == name)
    }

    const fn capability_label(self) -> &'static str {
        match self {
            Self::Federation => "io.myriad.runtime.federation-worker",
            Self::Persona => "io.myriad.runtime.persona-worker",
            Self::Rig => "io.myriad.runtime.rig-worker",
        }
    }

    /// Federation and persona are part of the split topology: an image that
    /// can run them requires their services. The rig worker is optional: it
    /// runs only where the Compose declares its service.
    pub(crate) const fn follows_image(self) -> bool {
        !matches!(self, Self::Rig)
    }

    /// Seconds a container gets to exit before it is killed. The persona
    /// worker drains its drivers; the rig worker puts its running jobs back.
    const fn stop_grace_secs(self) -> i32 {
        match self {
            Self::Persona => 45,
            Self::Rig => 30,
            Self::Federation => DEFAULT_STOP_GRACE_SECS,
        }
    }
}

const DEFAULT_STOP_GRACE_SECS: i32 = 15;

/// Stop grace for a container addressed by name.
pub(crate) fn stop_grace_secs(container: &str) -> i32 {
    AppWorker::from_container(container).map_or(DEFAULT_STOP_GRACE_SECS, AppWorker::stop_grace_secs)
}

/// The worker roles an image can run, read from its capability labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkerSupport {
    pub federation: bool,
    pub persona: bool,
    pub rig: bool,
}

impl WorkerSupport {
    pub(crate) fn from_labels(labels: &HashMap<String, String>) -> Self {
        let has = |worker: AppWorker| {
            labels
                .get(worker.capability_label())
                .is_some_and(|value| value == "1")
        };
        Self {
            federation: has(AppWorker::Federation),
            persona: has(AppWorker::Persona),
            rig: has(AppWorker::Rig),
        }
    }

    pub(crate) const fn supports(self, worker: AppWorker) -> bool {
        match worker {
            AppWorker::Federation => self.federation,
            AppWorker::Persona => self.persona,
            AppWorker::Rig => self.rig,
        }
    }

    /// Whether the worker has to be running beside a web backend of this
    /// image. A capability label alone never requires an optional worker.
    pub(crate) const fn expects(self, worker: AppWorker, declared: DeclaredWorkers) -> bool {
        self.supports(worker) && (worker.follows_image() || declared.declares(worker))
    }
}

/// The optional worker services the Compose in force declares. Whether such a
/// worker has to run is decided from this, not from whether a container of
/// that name happens to exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DeclaredWorkers {
    pub rig: bool,
}

impl DeclaredWorkers {
    /// From a resolved Compose model (`docker compose config --format json`).
    pub fn from_compose(config: &serde_json::Value) -> Self {
        Self {
            rig: config
                .get("services")
                .and_then(|services| services.get(AppWorker::Rig.service()))
                .is_some(),
        }
    }

    const fn declares(self, worker: AppWorker) -> bool {
        match worker {
            AppWorker::Rig => self.rig,
            AppWorker::Federation | AppWorker::Persona => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compose_declares_the_rig_worker_only_by_having_its_service() {
        let with = serde_json::json!({"services": {"backend": {}, "rig-worker": {}}});
        assert!(DeclaredWorkers::from_compose(&with).rig);
        for without in [
            serde_json::json!({"services": {"backend": {"environment": {"MYRIAD_RIG_JOBS": "worker"}}}}),
            serde_json::json!({"services": {"persona-worker": {}, "federation-worker": {}}}),
            serde_json::json!({}),
        ] {
            assert!(!DeclaredWorkers::from_compose(&without).rig, "{without}");
        }
    }

    #[test]
    fn a_capability_label_requires_the_split_workers_but_never_the_rig_worker() {
        let labels: HashMap<String, String> = AppWorker::ALL
            .into_iter()
            .map(|worker| (worker.capability_label().to_owned(), "1".to_owned()))
            .collect();
        let support = WorkerSupport::from_labels(&labels);
        let undeclared = DeclaredWorkers { rig: false };
        let declared = DeclaredWorkers { rig: true };
        assert!(support.expects(AppWorker::Federation, undeclared));
        assert!(support.expects(AppWorker::Persona, undeclared));
        assert!(!support.expects(AppWorker::Rig, undeclared));
        assert!(support.expects(AppWorker::Rig, declared));

        // Without the label a declaration starts nothing.
        let without_label = WorkerSupport {
            rig: false,
            ..support
        };
        assert!(!without_label.expects(AppWorker::Rig, declared));

        // Only the exact value "1" is a capability.
        let mut odd = labels.clone();
        odd.insert(AppWorker::Rig.capability_label().to_owned(), "true".into());
        assert!(!WorkerSupport::from_labels(&odd).rig);
    }
}
