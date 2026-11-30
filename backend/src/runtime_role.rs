//! Deployment roles are startup policy, never user permissions or DB defaults.
pub static PERSONA_RUNTIME_LOCAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub static FEDERATION_HTTP_ISOLATED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub static PERSONA_HTTP_ISOLATED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub static PERSONA_WORKER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeRole {
    Web,
    FederationWorker,
    PersonaWorker,
    /// Runs rig jobs from their records and nothing else (`rig_worker`).
    RigWorker,
    /// Explicit developer convenience; production must use isolated processes.
    All,
}

/// Where a deployment has its rig jobs run (`MYRIAD_RIG_JOBS`): a statement
/// of its topology, like its upstreams, never a site setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RigJobs {
    /// In the process that claims them. What an unset variable means.
    Here,
    /// In a rig worker: the processes claiming them leave them waiting, and
    /// run none even while no worker is up.
    Worker,
}

impl RigJobs {
    pub fn from_env() -> anyhow::Result<Self> {
        match std::env::var("MYRIAD_RIG_JOBS") {
            Ok(value) => Self::parse(Some(&value)),
            Err(std::env::VarError::NotPresent) => Self::parse(None),
            Err(error) => Err(error.into()),
        }
    }

    fn parse(value: Option<&str>) -> anyhow::Result<Self> {
        match value {
            None | Some("here") => Ok(Self::Here),
            Some("worker") => Ok(Self::Worker),
            Some(_) => anyhow::bail!("MYRIAD_RIG_JOBS must be here or worker"),
        }
    }
}

impl RuntimeRole {
    pub fn from_env() -> anyhow::Result<Self> {
        let executable = std::env::args_os().next();
        match executable
            .as_deref()
            .and_then(|path| std::path::Path::new(path).file_name())
            .and_then(|name| name.to_str())
        {
            Some("myriad-federation-worker") => return Ok(Self::FederationWorker),
            Some("myriad-persona-worker") => return Ok(Self::PersonaWorker),
            Some("myriad-rig-worker") => return Ok(Self::RigWorker),
            _ => {}
        }
        match std::env::var("MYRIAD_PROCESS_ROLE") {
            Ok(value) => Self::parse(
                &value,
                crate::config::AppConfig::is_production_environment(),
            ),
            Err(std::env::VarError::NotPresent) => Self::missing_role(),
            Err(error) => Err(error.into()),
        }
    }

    fn missing_role() -> anyhow::Result<Self> {
        anyhow::bail!(
            "MYRIAD_PROCESS_ROLE is required: migrate Compose and updater/Guard to the split \
             topology and set the backend role to web before upgrading; for local development \
             select all explicitly. Implicit combined execution is no longer supported"
        )
    }

    fn parse(value: &str, production: bool) -> anyhow::Result<Self> {
        match value {
            "web" => Ok(Self::Web),
            "federation-worker" => Ok(Self::FederationWorker),
            "persona-worker" => Ok(Self::PersonaWorker),
            "rig-worker" => Ok(Self::RigWorker),
            "all" if !production => Ok(Self::All),
            "all" => anyhow::bail!(
                "MYRIAD_PROCESS_ROLE=all is development-only; deploy separate workers"
            ),
            _ => anyhow::bail!(
                "MYRIAD_PROCESS_ROLE must be web, federation-worker, persona-worker, rig-worker, or development-only all"
            ),
        }
    }

    /// Whether rig jobs run in a process of this role, the deployment
    /// having `declared` where they run. A rig worker runs them, and so
    /// does the combined development process, whatever is declared; web and
    /// the persona worker (which claim them) run them unless a worker is
    /// declared; the federation worker has none.
    pub fn runs_rig_jobs(self, declared: RigJobs) -> bool {
        match self {
            Self::RigWorker | Self::All => true,
            Self::Web | Self::PersonaWorker => declared == RigJobs::Here,
            Self::FederationWorker => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_never_silently_combines_roles() {
        assert!(RuntimeRole::missing_role().is_err());
        assert_eq!(RuntimeRole::parse("web", true).unwrap(), RuntimeRole::Web);
        assert_eq!(
            RuntimeRole::parse("federation-worker", true).unwrap(),
            RuntimeRole::FederationWorker
        );
        assert_eq!(
            RuntimeRole::parse("persona-worker", true).unwrap(),
            RuntimeRole::PersonaWorker
        );
        assert_eq!(
            RuntimeRole::parse("rig-worker", true).unwrap(),
            RuntimeRole::RigWorker
        );
        assert!(RuntimeRole::parse("all", true).is_err());
        assert!(RuntimeRole::parse("federaton-worker", false).is_err());
        assert_eq!(RuntimeRole::parse("all", false).unwrap(), RuntimeRole::All);
    }

    #[test]
    fn where_rig_jobs_run_is_here_unless_a_worker_is_declared_and_nothing_else_is_taken() {
        assert_eq!(RigJobs::parse(None).unwrap(), RigJobs::Here);
        assert_eq!(RigJobs::parse(Some("here")).unwrap(), RigJobs::Here);
        assert_eq!(RigJobs::parse(Some("worker")).unwrap(), RigJobs::Worker);
        for other in ["", "Worker", "web", "true", "rig-worker"] {
            assert!(RigJobs::parse(Some(other)).is_err(), "{other:?}");
        }
    }

    #[test]
    fn rig_jobs_run_in_the_worker_and_in_those_claiming_them_only_with_none_declared() {
        use RuntimeRole::*;
        for (role, here, with_worker) in [
            (Web, true, false),
            (PersonaWorker, true, false),
            (RigWorker, true, true),
            (All, true, true),
            (FederationWorker, false, false),
        ] {
            assert_eq!(role.runs_rig_jobs(RigJobs::Here), here, "{role:?}");
            assert_eq!(role.runs_rig_jobs(RigJobs::Worker), with_worker, "{role:?}");
        }
    }
}
