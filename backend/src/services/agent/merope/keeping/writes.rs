//! What a going over writes outside the transaction that commits its
//! stretch, each in one of its own.

use chrono::{DateTime, FixedOffset};
use myriad_memory::keep::step::Got;
use myriad_nodes::stands::{RowOut, StillSo};
use sea_orm::DatabaseConnection;

use super::port::Want;
use super::{reads, reads_nodes, tape};
use crate::services::agent::merope::memory_nodes::{
    Beside, Error, RowIn, Written, forget, kept, placing::backlog, unbuilt, write_with,
};
use crate::services::her_log::pen::Thought;

/// `rows` on her nodes of `user_id`'s `audience`, and what goes `beside`
/// them; hers need `pen`.
pub(crate) struct WriteNodes<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub rows: &'a [RowIn],
    pub pen: &'a Thought,
    pub beside: &'a Beside,
}

impl Want for WriteNodes<'_> {
    type Got = Result<Written, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        write_with(
            db,
            self.user_id,
            self.audience,
            self.rows,
            Some(self.pen),
            self.beside,
        )
        .await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        match reads_nodes::of_nodes() {
            true => reads_nodes::put_on(self),
            false => reads::written(self),
        }
    }

    fn as_got(got: &Self::Got) -> Option<Got> {
        Some(match reads_nodes::of_nodes() {
            true => reads_nodes::wrote(got),
            false => Got::Wrote(got.is_ok()),
        })
    }
}

/// `user_id`'s private talk said from `from` until `until`, to be placed
/// later.
pub(crate) struct PlaceLater {
    pub user_id: i32,
    pub from: DateTime<FixedOffset>,
    pub until: DateTime<FixedOffset>,
}

impl Want for PlaceLater {
    type Got = ();

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        #[cfg(test)]
        super::port::put_off();
        backlog::keep(db, self.user_id, self.from, self.until).await;
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        Some(reads::placed_later(self))
    }

    /// Written or not, the way here goes on the same, and is not told.
    fn as_got((): &Self::Got) -> Option<Got> {
        Some(Got::Wrote(true))
    }
}

/// What rests on a memory they took back, gone from `user_id`'s `audience`.
pub(crate) struct TakenBackHere<'a> {
    pub user_id: i32,
    pub audience: &'a str,
}

impl Want for TakenBackHere<'_> {
    type Got = Result<(), Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        forget::taken_back_here(db, self.user_id, self.audience).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::taken_back(self)
    }

    fn as_got(got: &Self::Got) -> Option<Got> {
        Some(Got::Wrote(got.is_ok()))
    }
}

/// `node` built to nothing, holding the entries `seen`.
pub(crate) struct BuiltEmpty<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub node: &'a str,
    pub seen: &'a str,
}

impl Want for BuiltEmpty<'_> {
    type Got = ();

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        unbuilt::built_empty(db, self.user_id, self.audience, self.node, self.seen).await;
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::built_empty(self)
    }

    /// Written or not, as [`PlaceLater`].
    fn as_got((): &Self::Got) -> Option<Got> {
        Some(Got::Wrote(true))
    }
}

/// What `fact` (a memory) was put to and left standing, still so.
pub(crate) struct StandingSeen<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub fact: &'a str,
    pub still: &'a [StillSo],
}

impl Want for StandingSeen<'_> {
    type Got = ();

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        kept::seen(db, self.user_id, self.audience, self.fact, self.still).await;
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::standing_seen(self)
    }

    /// Written or not, as [`PlaceLater`].
    fn as_got((): &Self::Got) -> Option<Got> {
        Some(Got::Wrote(true))
    }
}

/// Each item a build started (`rows`), seen to hold.
pub(crate) struct StandingStarted<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub rows: &'a [RowOut],
}

impl Want for StandingStarted<'_> {
    type Got = ();

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        kept::started(db, self.user_id, self.audience, self.rows).await;
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::standing_started(self)
    }

    /// Written or not, as [`PlaceLater`].
    fn as_got((): &Self::Got) -> Option<Got> {
        Some(Got::Wrote(true))
    }
}
