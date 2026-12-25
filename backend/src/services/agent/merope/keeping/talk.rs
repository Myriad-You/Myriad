//! What was said in a private talk, as it is kept (`agent_messages`).

use myriad_memory::keep::pass::Read;
use myriad_merope::settle_raw as raw;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};

use super::port::Want;
use super::{reads, tape::Wanted};
use crate::services::agent::memory::unified::Audience;
use crate::services::agent::merope::chat_remember::settle_raw::{
    ELSEWHERE, SAID, Spoken, words_of,
};
use crate::services::agent::merope::memory_jobs::Failure;

type At = chrono::DateTime<chrono::FixedOffset>;

/// Which lines of a talk: the last [`raw::BEFORE_SHOWN`] before a moment, or
/// the first so many from it on.
#[derive(Clone, Copy)]
pub(crate) enum Lines {
    Before,
    From(i64),
}

/// The lines here from `from` on or ([`Lines::Before`]) before it, oldest
/// first. One kept on another of her ends (copied from there, or left for
/// her there) is context only; a draft never sent was not said.
pub(crate) struct LinesSaid<'a> {
    pub user_id: i32,
    pub present: &'a Audience,
    pub from: At,
    pub which: Lines,
}

impl Want for LinesSaid<'_> {
    type Got = Result<Vec<Spoken>, Failure>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let Self {
            user_id,
            present,
            from,
            which,
        } = self;
        let (side, order, limit) = match which {
            Lines::Before => ("<", "DESC", raw::BEFORE_SHOWN as i64),
            Lines::From(at_most) => (">=", "ASC", at_most),
        };
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                format!(
                    "SELECT m.id, m.role, m.content, m.created_at, \
                       COALESCE(m.metadata->>'inGame', '') = 'true' AS in_game, \
                       (m.metadata->'passed')::jsonb AS passed, \
                       {ELSEWHERE} AS elsewhere \
                     FROM agent_messages m \
                     JOIN agent_sessions s ON s.id = m.session_id \
                     WHERE (s.context->>'past') IS NULL AND s.user_id = $1 AND s.context->>'mode' = 'chat' \
                       AND (s.context->>'venue') IS NOT DISTINCT FROM $2 \
                       AND {SAID} \
                       AND m.created_at {side} $3 \
                     ORDER BY m.created_at {order}, m.id {order} LIMIT $4"
                ),
                [
                    user_id.into(),
                    present.group_id().map(str::to_string).into(),
                    from.into(),
                    limit.into(),
                ],
            ))
            .await
            .map_err(|_| Failure::Storage)?;
        let mut lines = Vec::new();
        for row in &rows {
            let read = || -> Result<Spoken, sea_orm::DbErr> {
                let theirs = row.try_get::<String>("", "role")? == "user";
                let text: String = row.try_get("", "content")?;
                let passed = row.try_get::<Option<serde_json::Value>>("", "passed")?;
                Ok(Spoken {
                    id: row.try_get("", "id")?,
                    theirs,
                    passed: if theirs {
                        crate::services::agent::sessions::passed_in(&text, passed.as_ref())
                    } else {
                        Vec::new()
                    },
                    text,
                    at: row.try_get("", "created_at")?,
                    gone: row.try_get("", "elsewhere")?,
                    in_game: row.try_get("", "in_game")?,
                })
            };
            lines.push(read().map_err(|_| Failure::Storage)?);
        }
        if matches!(which, Lines::Before) {
            lines.reverse();
        }
        Ok(lines)
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::lines_said(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::lines(got))
    }
}

/// Their message in this private talk that `words` ([`words_of`]) are, noted
/// as said at `input_at`, and when it was kept: the newest by then saying
/// that, or the newest.
pub(crate) struct TheirMessage<'a> {
    pub user_id: i32,
    pub present: &'a Audience,
    pub words: &'a str,
    pub input_at: At,
}

impl Want for TheirMessage<'_> {
    type Got = Option<(i32, At)>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT m.id, m.content, m.created_at FROM agent_messages m \
                 JOIN agent_sessions s ON s.id = m.session_id \
                 WHERE (s.context->>'past') IS NULL AND s.user_id = $1 AND s.context->>'mode' = 'chat' \
                   AND (s.context->>'venue') IS NOT DISTINCT FROM $2 \
                   AND m.role = 'user' AND (m.metadata->>'piece') IS NULL AND m.origin IS NULL \
                   AND m.created_at BETWEEN $3 AND $4 \
                 ORDER BY m.created_at DESC, m.id DESC LIMIT 8",
                [
                    self.user_id.into(),
                    self.present.group_id().map(str::to_string).into(),
                    (self.input_at - chrono::Duration::days(1)).into(),
                    self.input_at.into(),
                ],
            ))
            .await
            .ok()?;
        let mut newest = None;
        for row in rows {
            let said = (
                row.try_get::<i32>("", "id").ok()?,
                row.try_get("", "created_at").ok()?,
            );
            let content: String = row.try_get("", "content").ok()?;
            if words_of(&content).as_deref() == Some(self.words) {
                return Some(said);
            }
            newest = newest.or(Some(said));
        }
        newest
    }
}

/// Their message noted as a line of a game they were playing.
pub(crate) struct InAGame {
    pub message: i32,
}

impl Want for InAGame {
    type Got = ();

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let _ = db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE agent_messages SET metadata = (COALESCE(metadata::jsonb, '{}'::jsonb) \
                   || '{\"inGame\":true}'::jsonb)::json WHERE id = $1",
                [self.message.into()],
            ))
            .await;
    }
}
