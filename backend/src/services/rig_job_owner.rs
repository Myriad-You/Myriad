//! Whose a rig job is (`Owner`), kept on its record as `owner_scope` (with
//! `owner_user_id` for a site account), and where what its jobs make is kept
//! (`Storage`). The steps of a job know its owner only through these: the
//! account its paid calls are written to, and the root its files go under.

use std::path::{Path, PathBuf};

/// Whom a job's paid calls are written under in the cost ledger
/// (`Owner::ledger_subject`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerSubject {
    pub subject_id: i32,
    /// The rig API tenant the calls are made for (`ai_cost_ledger.tenant_id`).
    pub tenant_id: Option<String>,
}

/// The scope of the site's own jobs, as a record keeps it.
const SITE: &str = "site";

/// The scope of a rig API tenant's jobs, before its id.
const TENANT: &str = "tenant:";

/// A tenant id as `rig_api_tenants` makes them (`ten_` and hex): one that
/// cannot walk out of the directory it names.
fn valid_tenant_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// A tenant's id, of the shape `rig_api_tenants` gives them (ASCII letters,
/// digits and `_`, at most 40): the only way to a tenant's owner and
/// storage, so that no path is ever made of a string not checked so.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// `id`, when it is of a tenant id's shape.
    pub fn parse(id: &str) -> Option<Self> {
        valid_tenant_id(id).then(|| Self(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for TenantId {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for TenantId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<TenantId> for sea_orm::Value {
    fn from(id: TenantId) -> Self {
        id.0.into()
    }
}

/// Whose a job is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The site, asked by its owner's account. Its jobs keep what they make
    /// where the site always has, one place for the whole site.
    Site { user_id: i32 },
    /// A tenant of the rig API (`rig_api_tenants.id`): its jobs are recorded
    /// under the caller its quotas count by, and keep what they make under a
    /// root of its own.
    Tenant { tenant_id: TenantId },
    /// A scope of its own, for tests of what keeps one owner's jobs apart
    /// from another's: no site account, its own root.
    #[cfg(test)]
    Isolated(String),
}

impl Owner {
    /// The owner's scope, as the job's record keeps it (`owner_scope`).
    pub fn scope(&self) -> String {
        match self {
            Self::Site { .. } => SITE.to_owned(),
            Self::Tenant { tenant_id } => format!("{TENANT}{tenant_id}"),
            #[cfg(test)]
            Self::Isolated(name) => format!("test:{name}"),
        }
    }

    /// Who asks for the owner's jobs, as their records and keys are kept
    /// (`caller`): every lookup by caller is the owner's alone. The site's
    /// is its account, `user:<id>`.
    pub fn caller(&self) -> String {
        match self {
            Self::Site { user_id } => super::user_caller(*user_id),
            Self::Tenant { tenant_id } => Self::tenant_caller(tenant_id),
            #[cfg(test)]
            Self::Isolated(name) => format!("test:{name}"),
        }
    }

    /// The caller a tenant's jobs are recorded under (`caller`), from its id
    /// as a string: a name to look rows up by, never a path.
    pub fn tenant_caller(tenant_id: &str) -> String {
        format!("{TENANT}{tenant_id}")
    }

    /// The site account the job belongs to, when the owner is one (`owner_user_id`).
    pub fn user_id(&self) -> Option<i32> {
        match self {
            Self::Site { user_id } => Some(*user_id),
            Self::Tenant { .. } => None,
            #[cfg(test)]
            Self::Isolated(_) => None,
        }
    }

    /// Whom the job's paid calls are written under in the cost ledger: the
    /// site account; for a tenant, the site account that keeps it, with the
    /// tenant beside it, never no one. None: the tenant is gone.
    pub async fn ledger_subject(
        &self,
        db: &impl sea_orm::ConnectionTrait,
    ) -> Result<Option<LedgerSubject>, sea_orm::DbErr> {
        match self {
            Self::Site { user_id } => Ok(Some(LedgerSubject {
                subject_id: *user_id,
                tenant_id: None,
            })),
            Self::Tenant { tenant_id } => {
                let keeper = db
                    .query_one_raw(sea_orm::Statement::from_sql_and_values(
                        sea_orm::DbBackend::Postgres,
                        "SELECT owner_user_id FROM rig_api_tenants WHERE id = $1",
                        [tenant_id.as_str().into()],
                    ))
                    .await?
                    .map(|row| row.try_get::<i32>("", "owner_user_id"))
                    .transpose()?;
                Ok(keeper.map(|subject_id| LedgerSubject {
                    subject_id,
                    tenant_id: Some(tenant_id.to_string()),
                }))
            }
            #[cfg(test)]
            Self::Isolated(_) => Ok(Some(LedgerSubject {
                subject_id: 0,
                tenant_id: None,
            })),
        }
    }

    /// Where what the owner's jobs make is kept.
    pub fn storage(&self) -> Storage {
        match self {
            Self::Site { .. } => Storage::site(),
            Self::Tenant { tenant_id } => Storage::tenant(tenant_id),
            #[cfg(test)]
            Self::Isolated(name) => Storage {
                root: std::env::temp_dir().join(format!("rig-owner-{name}")),
                tenant: None,
            },
        }
    }

    /// The owner a record names: its scope and its site account. None for a
    /// scope this build does not know, or a site job whose account is gone.
    pub fn of_record(scope: &str, user_id: Option<i32>) -> Option<Self> {
        match scope {
            SITE => user_id.map(|user_id| Self::Site { user_id }),
            scope if scope.starts_with(TENANT) => scope
                .strip_prefix(TENANT)
                .and_then(TenantId::parse)
                .map(|tenant_id| Self::Tenant { tenant_id }),
            #[cfg(test)]
            scope => scope
                .strip_prefix("test:")
                .map(|name| Self::Isolated(name.to_owned())),
            #[cfg(not(test))]
            _ => None,
        }
    }
}

/// One owner's root for what its jobs make; each kind of file has its own
/// directory under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Storage {
    root: PathBuf,
    /// The tenant whose it is: its root is the one under `tenants_root` of
    /// this name, and nothing in it is removed but through that directory.
    tenant: Option<TenantId>,
}

impl Storage {
    /// The site's: `merope/` under the data directory (`site_under`). A test
    /// build has a data directory of its own in a temporary directory in its
    /// place, so that no test writes to or prunes the site's files.
    pub fn site() -> Self {
        #[cfg(not(test))]
        let data = crate::services::data_paths::paths().root.clone();
        #[cfg(test)]
        let data = test_data_root();
        Self::site_under(&data)
    }

    /// A tenant's: `rig-tenants/<id>/` under the data directory, apart from
    /// the site's and every other tenant's.
    pub fn tenant(tenant_id: &TenantId) -> Self {
        Self {
            root: Self::tenants_root().join(tenant_id.as_str()),
            tenant: Some(tenant_id.clone()),
        }
    }

    /// Where every tenant's storage is (`tenant`).
    pub fn tenants_root() -> PathBuf {
        #[cfg(not(test))]
        let data = crate::services::data_paths::paths().root.clone();
        #[cfg(test)]
        let data = test_data_root();
        data.join("rig-tenants")
    }

    /// The site's storage under the data directory `data`.
    pub fn site_under(data: &Path) -> Self {
        Self {
            root: data.join("merope"),
            tenant: None,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The tenant whose storage it is; None for the site's.
    pub fn tenant_id(&self) -> Option<&TenantId> {
        self.tenant.as_ref()
    }

    /// The scope of the owner whose storage it is, as its jobs' records keep
    /// it (`Owner::scope`).
    pub fn owner_scope(&self) -> String {
        match &self.tenant {
            Some(tenant_id) => format!("{TENANT}{tenant_id}"),
            None => SITE.to_owned(),
        }
    }

    /// `parts` under this storage's root removed (a directory with all in
    /// it, or a file) through `remove_within`: from the tenants root for a
    /// tenant's (the tenant's own directory itself with no `parts`), from
    /// the root for another's. True when there was something to remove.
    pub async fn remove_within(&self, parts: &[&str]) -> std::io::Result<bool> {
        match &self.tenant {
            Some(tenant_id) => {
                let mut steps = vec![tenant_id.as_str()];
                steps.extend_from_slice(parts);
                remove_within(&Self::tenants_root(), &steps).await
            }
            None => remove_within(&self.root, parts).await,
        }
    }
}

/// One name a path is made of: no separator, not `.` or `..`, not empty.
fn plain_step(step: &str) -> bool {
    let mut components = Path::new(step).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(name)), None) if name == step
    ) && !step.contains(['/', '\\', '\0'])
}

/// A removal refused (`remove_within`), as an error; written to the log the
/// first time it is refused in this process, so that one planted symlink is
/// told, and then not again at every prune.
fn refused(why: String) -> std::io::Error {
    static TOLD: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::LazyLock::new(Default::default);
    if TOLD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(why.clone())
    {
        tracing::warn!(refused = %why, "a removal was refused: not where it is named, or through a symlink");
    }
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, why)
}

/// What `steps` name under `base` removed: a directory with all in it, or a
/// file. Only when every step is one plain name and none is a symlink, so
/// that the path, canonical, is `base` canonical with `steps` after it: its
/// parent exactly the directory it is named in, its last component the last
/// step. A symlink anywhere on the way (the target itself too) is refused,
/// never followed. False when there is nothing there to remove.
pub async fn remove_within(base: &Path, steps: &[&str]) -> std::io::Result<bool> {
    let Some(last) = steps.last() else {
        return Err(refused(format!(
            "nothing under {} named to remove",
            base.display()
        )));
    };
    if let Some(step) = steps.iter().find(|step| !plain_step(step)) {
        return Err(refused(format!("{step:?} is not one plain name")));
    }
    let base = match tokio::fs::canonicalize(base).await {
        Ok(base) => base,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut at = base.clone();
    let mut is_dir = false;
    for step in steps {
        at.push(step);
        let meta = match tokio::fs::symlink_metadata(&at).await {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() {
            return Err(refused(format!("{} is a symlink", at.display())));
        }
        is_dir = meta.is_dir();
    }
    let canonical = tokio::fs::canonicalize(&at).await?;
    let parent = match at.parent() {
        Some(parent) => tokio::fs::canonicalize(parent).await?,
        None => return Err(refused(format!("{} has no parent", at.display()))),
    };
    let expected_parent = steps[..steps.len() - 1]
        .iter()
        .fold(base, |path, step| path.join(step));
    if canonical != at
        || canonical.parent() != Some(parent.as_path())
        || parent != expected_parent
        || canonical.file_name() != Some(std::ffi::OsStr::new(last))
    {
        return Err(refused(format!(
            "{} is not where it is named",
            at.display()
        )));
    }
    if is_dir {
        tokio::fs::remove_dir_all(&canonical).await?;
    } else {
        tokio::fs::remove_file(&canonical).await?;
    }
    Ok(true)
}

/// The data directory the site's storage is under in a test build: one per
/// test process, in the temporary directory.
#[cfg(test)]
pub fn test_data_root() -> PathBuf {
    static ROOT: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        std::env::temp_dir().join(format!("myriad-test-data-{}", std::process::id()))
    });
    ROOT.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_reads_back_from_its_record_as_it_was_written() {
        let site = Owner::Site { user_id: 7 };
        assert_eq!(
            Owner::of_record(&site.scope(), site.user_id()),
            Some(site.clone())
        );
        let isolated = Owner::Isolated("a".into());
        assert_eq!(
            Owner::of_record(&isolated.scope(), isolated.user_id()),
            Some(isolated.clone())
        );
        // A site job whose account is gone has no owner; nor has a scope this build does not know.
        assert_eq!(Owner::of_record("site", None), None);
        assert_eq!(Owner::of_record("elsewhere:1", Some(7)), None);
        // A tenant's jobs are recorded under the caller its quotas count by.
        let tenant = Owner::Tenant {
            tenant_id: TenantId::parse("ten_0123abcd").unwrap(),
        };
        assert_eq!(
            tenant.caller(),
            crate::services::rig_api::quota::tenant_caller("ten_0123abcd")
        );
        assert_eq!(tenant.caller(), "tenant:ten_0123abcd");
        assert_eq!(
            Owner::of_record(&tenant.scope(), tenant.user_id()),
            Some(tenant.clone())
        );
        assert_eq!(Owner::of_record("tenant:../site", None), None);
        assert_ne!(tenant.storage(), Storage::site());
        assert_ne!(
            tenant.storage(),
            Owner::Tenant {
                tenant_id: TenantId::parse("ten_other").unwrap()
            }
            .storage()
        );
        // Each owner asks under its own caller: the site's is its account.
        assert_eq!(
            (site.caller(), isolated.caller()),
            ("user:7".to_owned(), "test:a".to_owned())
        );
    }

    #[test]
    fn every_site_account_keeps_to_the_sites_one_root_and_another_scope_to_its_own() {
        // The site's storage is `merope/` under the data directory: in a
        // test build, a temporary one, never the site's.
        let data = crate::services::data_paths::paths().root.clone();
        assert_eq!(Storage::site_under(&data).root(), Path::new("data/merope"));
        let root = Storage::site().root().to_path_buf();
        assert_eq!(root, test_data_root().join("merope"));
        assert!(root.starts_with(std::env::temp_dir()) && !root.starts_with(&data));
        assert_eq!(Owner::Site { user_id: 7 }.storage().root(), root);
        assert_eq!(Owner::Site { user_id: 8 }.storage(), Storage::site());
        let a = Owner::Isolated("a".into()).storage();
        let b = Owner::Isolated("b".into()).storage();
        assert_ne!(a, b);
        assert!(!a.root().starts_with(&root) && !b.root().starts_with(a.root()));
    }

    #[test]
    fn a_tenant_id_is_only_of_its_shape() {
        assert!(TenantId::parse("ten_0123abcd").is_some());
        for id in [
            "",
            "..",
            ".",
            "a/b",
            "/etc",
            "ten_x/..",
            "ten x",
            "ten\0x",
            "ten-x",
            &"a".repeat(41),
        ] {
            assert!(TenantId::parse(id).is_none(), "{id:?}");
            assert!(
                Owner::of_record(&format!("tenant:{id}"), None).is_none(),
                "{id:?}"
            );
        }
    }

    #[tokio::test]
    async fn only_a_plain_name_under_its_base_with_no_symlink_on_the_way_is_removed() {
        let base = std::env::temp_dir().join(format!(
            "rigshares-within-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let outside = base.join("outside");
        let inside = base.join("root");
        std::fs::create_dir_all(outside.join("dir")).unwrap();
        std::fs::write(outside.join("dir").join("keep.txt"), b"keep").unwrap();
        std::fs::create_dir_all(inside.join("own").join("deep")).unwrap();
        std::fs::write(inside.join("own").join("deep").join("a.txt"), b"a").unwrap();
        for steps in [
            &[][..],
            &[".."],
            &["."],
            &[""],
            &["own/deep"],
            &["..", "outside"],
            &["/tmp"],
        ] {
            assert!(remove_within(&inside, steps).await.is_err(), "{steps:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
            assert!(remove_within(&inside, &["link"]).await.is_err());
            assert!(remove_within(&inside, &["link", "dir"]).await.is_err());
            assert!(inside.join("link").exists());
        }
        assert!(outside.join("dir").join("keep.txt").exists());
        assert!(!remove_within(&inside, &["none"]).await.unwrap());
        assert!(
            remove_within(&inside, &["own", "deep", "a.txt"])
                .await
                .unwrap()
        );
        assert!(remove_within(&inside, &["own"]).await.unwrap());
        assert!(!inside.join("own").exists());
        assert!(outside.join("dir").join("keep.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_refused_symlink_is_told_once_however_often_it_is_refused() {
        #[derive(Clone, Default)]
        struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let base =
            std::env::temp_dir().join(format!("rigshares-told-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::fs::create_dir_all(base.join("root")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("root").join("planted"))
            .unwrap();
        let log = Captured::default();
        let writer = log.clone();
        let _logging = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish(),
        );
        for _ in 0..3 {
            assert!(
                remove_within(&base.join("root"), &["planted"])
                    .await
                    .is_err()
            );
        }
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        assert_eq!(text.matches("a removal was refused").count(), 1, "{text}");
        assert!(text.contains("planted"), "{text}");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
