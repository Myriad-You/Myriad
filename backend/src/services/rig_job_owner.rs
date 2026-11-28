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

/// Whose a job is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The site, asked by its owner's account. Its jobs keep what they make
    /// where the site always has, one place for the whole site.
    Site { user_id: i32 },
    /// A tenant of the rig API (`rig_api_tenants.id`): its jobs are recorded
    /// under the caller its quotas count by, and keep what they make under a
    /// root of its own.
    Tenant { tenant_id: String },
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
            Self::Tenant { tenant_id } => format!("{TENANT}{tenant_id}"),
            #[cfg(test)]
            Self::Isolated(name) => format!("test:{name}"),
        }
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
                        [tenant_id.clone().into()],
                    ))
                    .await?
                    .map(|row| row.try_get::<i32>("", "owner_user_id"))
                    .transpose()?;
                Ok(keeper.map(|subject_id| LedgerSubject {
                    subject_id,
                    tenant_id: Some(tenant_id.clone()),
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
                .filter(|id| valid_tenant_id(id))
                .map(|id| Self::Tenant {
                    tenant_id: id.to_owned(),
                }),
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
    pub fn tenant(tenant_id: &str) -> Self {
        #[cfg(not(test))]
        let data = crate::services::data_paths::paths().root.clone();
        #[cfg(test)]
        let data = test_data_root();
        Self {
            root: data.join("rig-tenants").join(tenant_id),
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
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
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
            tenant_id: "ten_0123abcd".into(),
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
                tenant_id: "ten_other".into()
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
}
