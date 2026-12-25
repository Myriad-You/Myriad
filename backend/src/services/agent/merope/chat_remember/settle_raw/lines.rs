//! The lines of a private talk as they are kept (`agent_messages`): which
//! are gone over with a stretch, and which were already.

use myriad_merope::settle_raw::{self as raw, stretch};

use crate::services::agent::memory::unified::Audience;
pub(super) use crate::services::agent::merope::keeping::Lines;
use crate::services::agent::merope::keeping::{InAGame, LinesSaid, TheirMessage, want};
use crate::services::agent::merope::memory_jobs::Failure;

/// One line of the talk, as it was said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Spoken {
    /// Its message (`agent_messages.id`).
    pub id: i32,
    pub theirs: bool,
    pub text: String,
    pub at: chrono::DateTime<chrono::FixedOffset>,
    /// Already gone over, or kept on another of her ends: shown as context
    /// only.
    pub gone: bool,
    /// A line of a game they were playing.
    pub in_game: bool,
    /// Where in `text` the words they passed on are, not their own (a
    /// message forwarded from someone else, `sessions::PASSED`): shown as
    /// passed, context only.
    pub passed: Vec<std::ops::Range<usize>>,
}

impl Spoken {
    /// What of it is theirs, or hers: all of it, but for what they passed on.
    pub fn own_words(&self) -> String {
        if self.passed.is_empty() {
            return self.text.clone();
        }
        raw::own_words(&self.text, &self.passed)
    }
}

/// Their words as a stretch holds them: however long, when there is enough
/// in them to be gone over.
pub(in crate::services::agent::merope) use myriad_merope::chat_remember::words_of;

/// Their message in this private talk that `words` ([`words_of`]) are, noted
/// as said at `input_at`, and when it was kept: the newest by then saying
/// that, or the newest. A stretch is of its messages, each said when it was
/// kept (a moment before it is noted as said).
pub(in crate::services::agent::merope::chat_remember) async fn their_message(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &Audience,
    words: &str,
    input_at: chrono::DateTime<chrono::FixedOffset>,
) -> Option<(i32, chrono::DateTime<chrono::FixedOffset>)> {
    want(
        db,
        TheirMessage {
            user_id,
            present,
            words,
            input_at,
        },
    )
    .await
}

/// Notes their message as a line of a game they were playing.
pub(in crate::services::agent::merope::chat_remember) async fn of_a_game(
    db: &sea_orm::DatabaseConnection,
    message: i32,
) {
    want(db, InAGame { message }).await;
}

/// The lines of a talk gone over lately (each when it was said, and its
/// message), those within [`stretch::READ_SLACK_SECS`] of the last: what the
/// next stretch need not go over again.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::services::agent::merope) struct Read {
    pub lines: Vec<(chrono::DateTime<chrono::FixedOffset>, i32)>,
    /// The message a pass ended within, and how many of its parts are gone
    /// over (`raw::line_parts`).
    #[serde(default)]
    pub partway: Option<(i32, usize)>,
}

impl Read {
    pub fn has(&self, id: i32) -> bool {
        self.lines.iter().any(|(_, read)| *read == id)
    }

    /// These read too: only those lately before the last kept
    /// ([`stretch::read_with`]).
    pub fn with(mut self, read: &[(chrono::DateTime<chrono::FixedOffset>, i32)]) -> Self {
        self.lines.extend_from_slice(read);
        let messages: Vec<String> = self.lines.iter().map(|(_, id)| id.to_string()).collect();
        let lines: Vec<stretch::ReadLine> = (self.lines.iter().zip(&messages))
            .map(|((at, _), message)| stretch::ReadLine { at: *at, message })
            .collect();
        let (had, now) = lines.split_at(lines.len() - read.len());
        let kept = stretch::read_with(had, now);
        self.lines = kept.into_iter().map(|index| self.lines[index]).collect();
        // Those of one moment by their message, as the job keeps them.
        self.lines.sort();
        self
    }

    /// Where a stretch from `from` looks for lines from: a little before
    /// the last one gone over, for lines written late; a little before
    /// `from` with none gone over that is known of, for what was noted as
    /// said after its message was kept.
    pub fn looks_from(
        read: Option<&Self>,
        from: chrono::DateTime<chrono::FixedOffset>,
    ) -> chrono::DateTime<chrono::FixedOffset> {
        let said: Vec<_> = read
            .map(|read| read.lines.iter().map(|(at, _)| *at).collect())
            .unwrap_or_default();
        stretch::looks_from(&said, from)
    }
}

/// Of `lines`, read now: each is gone over once.
pub(super) fn read_of(lines: &[Spoken]) -> Vec<(chrono::DateTime<chrono::FixedOffset>, i32)> {
    let mut read: Vec<_> = lines.iter().map(|line| (line.at, line.id)).collect();
    read.dedup();
    read
}

/// The lines here from `from` on or ([`Lines::Before`]) before it, oldest
/// first. One kept on another of her ends (copied from there, or left for
/// her there) is context only; a draft never sent was not said.
pub(super) async fn lines(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &Audience,
    from: chrono::DateTime<chrono::FixedOffset>,
    which: Lines,
) -> Result<Vec<Spoken>, Failure> {
    want(
        db,
        LinesSaid {
            user_id,
            present,
            from,
            which,
        },
    )
    .await
}

/// Whether a line of a talk, `agent_messages` `m`, is none of hers to keep
/// here: kept on another of her ends (copied from there, left for her there,
/// or said from there through the site), or said with her switch off.
pub(in crate::services::agent::merope) const ELSEWHERE: &str = "(m.origin IS NOT NULL \
     OR COALESCE(m.metadata->>'leftForHer', '') = 'true' \
     OR COALESCE(m.metadata->>'withoutHer', '') = 'true' \
     OR (m.metadata->>'lentSay') IS NOT NULL)";

/// What was said in a talk, of `agent_messages` `m`: hers and theirs, no
/// piece of work coming back, no draft never sent.
pub(in crate::services::agent::merope) const SAID: &str = "m.role IN ('user', 'assistant') \
     AND (m.metadata->>'piece') IS NULL AND (m.metadata->>'cutOff') IS DISTINCT FROM 'unsent'";
