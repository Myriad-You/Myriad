//! The Figure Studio apps connected to this site, and the key each one holds.
//!
//! The site owner adds one and copies its connection code once; only the
//! key's sha256 is kept. A key reads and edits the owner's figures
//! (`middleware::figure_studio`) and nothing else: it is not a JWT, so every
//! other route refuses it. It does not expire, nor does the owner's password
//! or signing out end it: it is good until the owner or the app removes it.
//! While the site has another owner it opens nothing, and is kept: it opens
//! again should its maker be the owner again.

use chrono::{DateTime, FixedOffset};
use rand::Rng;
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, QueryResult, Statement,
    TransactionTrait,
};
use sha2::{Digest, Sha256};

/// Every key starts with this.
pub const TOKEN_PREFIX: &str = "mfs_";
/// The random part: 32 bytes in lowercase hex.
const TOKEN_BODY_CHARS: usize = 64;
/// Shown in the list so the owner can tell keys apart: the prefix and the
/// first 8 characters after it.
const TOKEN_HINT_CHARS: usize = TOKEN_PREFIX.len() + 8;
/// Keys one site may have.
pub const MAX_KEYS: i64 = 10;
pub const MAX_NAME_CHARS: usize = 80;
/// Use is recorded at most this often.
const USED_EVERY_SECS: i64 = 60;
/// Serializes adding keys so the limit holds under concurrent requests.
const KEYS_LOCK: i64 = 0x4D59_4649_4753_4B59; // "MYFIGSKY"

const COLUMNS: &str = "id, user_id, name, token_hint, created_at, last_used_at";

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// `fsk_<uuid simple>`.
    pub id: String,
    pub user_id: i32,
    pub name: String,
    pub token_hint: String,
    pub created_at: DateTime<FixedOffset>,
    pub last_used_at: Option<DateTime<FixedOffset>>,
}

impl Key {
    fn from_row(row: &QueryResult) -> Result<Self, DbErr> {
        Ok(Self {
            id: row.try_get("", "id")?,
            user_id: row.try_get("", "user_id")?,
            name: row.try_get("", "name")?,
            token_hint: row.try_get("", "token_hint")?,
            created_at: row.try_get("", "created_at")?,
            last_used_at: row.try_get("", "last_used_at")?,
        })
    }
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("{TOKEN_PREFIX}{}", hex::encode(bytes))
}

/// The shape of a key, before anything is looked up.
pub fn well_formed(token: &str) -> bool {
    token.strip_prefix(TOKEN_PREFIX).is_some_and(|body| {
        body.len() == TOKEN_BODY_CHARS
            && body.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn token_hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn statement(sql: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

#[derive(Debug)]
pub enum AddError {
    Limit,
    Db(DbErr),
}

impl From<DbErr> for AddError {
    fn from(error: DbErr) -> Self {
        Self::Db(error)
    }
}

/// Adds a key for the owner `user_id`. The key itself is returned this once
/// and never again.
pub async fn add(
    db: &DatabaseConnection,
    user_id: i32,
    name: &str,
) -> Result<(Key, String), AddError> {
    let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
    let txn = db.begin().await?;
    txn.execute_raw(statement(
        "SELECT pg_advisory_xact_lock($1)",
        vec![KEYS_LOCK.into()],
    ))
    .await?;
    let held = txn
        .query_one_raw(statement(
            "SELECT COUNT(*)::BIGINT AS count FROM figure_studio_keys WHERE user_id = $1",
            vec![user_id.into()],
        ))
        .await?
        .map(|row| row.try_get::<i64>("", "count"))
        .transpose()?
        .unwrap_or(0);
    if held >= MAX_KEYS {
        return Err(AddError::Limit);
    }
    let token = new_token();
    let row = txn
        .query_one_raw(statement(
            &format!(
                "INSERT INTO figure_studio_keys \
                 (id, user_id, name, token_hash, token_hint, created_at) \
                 VALUES ($1, $2, $3, $4, $5, $6::timestamptz) RETURNING {COLUMNS}"
            ),
            vec![
                format!("fsk_{}", uuid::Uuid::new_v4().simple()).into(),
                user_id.into(),
                name.into(),
                token_hash(&token).into(),
                token[..TOKEN_HINT_CHARS].to_string().into(),
                crate::clock::now().into(),
            ],
        ))
        .await?
        .ok_or(DbErr::RecordNotInserted)?;
    let key = Key::from_row(&row)?;
    txn.commit().await?;
    Ok((key, token))
}

/// The owner's keys, newest first.
pub async fn list<C: ConnectionTrait>(db: &C, user_id: i32) -> Result<Vec<Key>, DbErr> {
    db.query_all_raw(statement(
        &format!(
            "SELECT {COLUMNS} FROM figure_studio_keys WHERE user_id = $1 \
             ORDER BY created_at DESC, id"
        ),
        vec![user_id.into()],
    ))
    .await?
    .iter()
    .map(Key::from_row)
    .collect()
}

/// Removes the owner's key `id`: it opens nothing from here on. `false` when
/// the owner has no such key.
pub async fn remove<C: ConnectionTrait>(db: &C, user_id: i32, id: &str) -> Result<bool, DbErr> {
    let gone = db
        .execute_raw(statement(
            "DELETE FROM figure_studio_keys WHERE id = $1 AND user_id = $2",
            vec![id.into(), user_id.into()],
        ))
        .await?;
    Ok(gone.rows_affected() > 0)
}

/// The key that is `token`, while it belongs to the site's owner `owner`.
/// `None` when it opens nothing, as one of a previous owner's does. That one
/// is not removed here: who the owner is may be a moment out of date.
pub async fn authenticate<C: ConnectionTrait>(
    db: &C,
    token: &str,
    owner: Option<i32>,
) -> Result<Option<Key>, DbErr> {
    if !well_formed(token) {
        return Ok(None);
    }
    let Some(row) = db
        .query_one_raw(statement(
            &format!("SELECT {COLUMNS} FROM figure_studio_keys WHERE token_hash = $1"),
            vec![token_hash(token).into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let key = Key::from_row(&row)?;
    Ok(Some(key).filter(|key| owner == Some(key.user_id)))
}

/// Records that the key was just used, at most once a minute.
pub async fn used<C: ConnectionTrait>(db: &C, id: &str) -> Result<(), DbErr> {
    db.execute_raw(statement(
        "UPDATE figure_studio_keys SET last_used_at = $3::timestamptz \
         WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < $3::timestamptz - make_interval(secs => $2))",
        vec![id.into(), (USED_EVERY_SECS as f64).into(), crate::clock::now().into()],
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_the_prefix_and_64_hex_characters() {
        let token = new_token();
        assert!(well_formed(&token));
        assert_ne!(new_token(), token);
        for bad in [
            "",
            "mfs_",
            "mfs_short",
            &format!("mfs_{}", "G".repeat(64)),
            &format!("mys_{}", "a".repeat(64)),
        ] {
            assert!(!well_formed(bad), "{bad}");
        }
    }

    /// Adding, the limit, use, removal and a changed owner, on a real
    /// database (an isolated schema; skipped without a test database).
    #[tokio::test]
    async fn keys_on_a_database() {
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (41, 'owner41'), (42, 'next42')",
        )
        .await
        .unwrap();

        let (key, token) = add(db, 41, "  MacBook  ").await.unwrap();
        assert_eq!(key.name, "MacBook");
        assert!(token.starts_with(&key.token_hint) && key.token_hint.len() == 12);
        let stored: String = db
            .query_one_raw(statement(
                "SELECT token_hash FROM figure_studio_keys WHERE id = $1",
                vec![key.id.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "token_hash")
            .unwrap();
        assert_ne!(stored, token, "only the hash is kept");

        let found = authenticate(db, &token, Some(41)).await.unwrap().unwrap();
        assert_eq!(found.id, key.id);
        assert!(
            authenticate(db, &new_token(), Some(41))
                .await
                .unwrap()
                .is_none()
        );
        assert!(authenticate(db, &token, None).await.unwrap().is_none());
        used(db, &key.id).await.unwrap();
        assert!(list(db, 41).await.unwrap()[0].last_used_at.is_some());

        assert!(!remove(db, 42, &key.id).await.unwrap(), "not 42's");
        assert!(remove(db, 41, &key.id).await.unwrap());
        assert!(!remove(db, 41, &key.id).await.unwrap(), "already gone");
        assert!(authenticate(db, &token, Some(41)).await.unwrap().is_none());

        for n in 1..MAX_KEYS {
            add(db, 41, &format!("k{n}")).await.unwrap();
        }
        // One place left, and several asking for it at once.
        let asked = futures::future::join_all((0..4).map(|_| add(db, 41, "last"))).await;
        assert_eq!(asked.iter().filter(|added| added.is_ok()).count(), 1);
        assert_eq!(list(db, 41).await.unwrap().len(), MAX_KEYS as usize);
        assert!(matches!(
            add(db, 41, "eleventh").await,
            Err(AddError::Limit)
        ));

        // A former owner's opens nothing.
        let (_, old) = add(db, 42, "old owner's").await.unwrap();
        assert!(authenticate(db, &old, Some(41)).await.unwrap().is_none());
        assert!(authenticate(db, &old, Some(42)).await.unwrap().is_some());

        fixture.close().await;
    }
}
