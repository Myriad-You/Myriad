//! What she remembers, read for a going over: never as her remembering it
//! (`unified::quietly`).

use std::collections::HashSet;

use myriad_memory::keep::pass::Read;
use sea_orm::{DatabaseConnection, DbErr};

use super::port::Want;
use super::{reads, reads_nodes, tape::Wanted};
use crate::services::agent::memory::unified::{self, Audience, MemoryKind, MemoryRecord};
use crate::services::agent::merope::{memory_nodes::take_back_check, store};

/// Who the site's owner is.
pub(crate) struct SiteOwner;

impl Want for SiteOwner {
    type Got = Result<Option<i32>, DbErr>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        crate::services::principal::site_owner_id(db).await
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::site_owner())
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::read(got, |owner| Read::SiteOwner(*owner)))
    }
}

/// What `user_id` asked her not to keep.
pub(crate) struct AskedNotToKeep {
    pub user_id: i32,
}

impl Want for AskedNotToKeep {
    type Got = Result<Vec<MemoryRecord>, DbErr>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        unified::asked_not_to_keep(db, self.user_id).await
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::asked_not_to_keep(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::asked(got))
    }
}

/// Of `memories`, those of `user_id` waiting for the second look.
pub(crate) struct AwaitingSecondLook<'a> {
    pub user_id: i32,
    pub memories: &'a [String],
}

impl Want for AwaitingSecondLook<'_> {
    type Got = Result<HashSet<String>, DbErr>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        take_back_check::waiting_of(db, self.user_id, self.memories).await
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::awaiting(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::waiting(got))
    }
}

/// All she has of `user_id` now, of `kinds`, that may be said in front of
/// `present`.
pub(crate) struct ActiveMemories<'a> {
    pub user_id: i32,
    pub present: &'a Audience,
    pub kinds: &'a [MemoryKind],
}

impl Want for ActiveMemories<'_> {
    type Got = Result<Vec<MemoryRecord>, DbErr>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        unified::active_in(db, self.user_id, self.present, self.kinds).await
    }

    fn wanted(&self) -> Option<Wanted> {
        reads::about_them(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(match reads_nodes::of_nodes() {
            true => reads_nodes::kept(got),
            false => reads::memories(got),
        })
    }
}

/// What `said` brings to mind of `user_id` in front of `present`, as she
/// would be told it, with nothing on her mind before.
pub(crate) struct BroughtToMind<'a> {
    pub user_id: i32,
    pub present: &'a Audience,
    pub said: &'a str,
    pub at_most: usize,
}

impl Want for BroughtToMind<'_> {
    type Got = Result<Vec<String>, anyhow::Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let (recalled, _) = unified::quietly(store::recall_remembered_primed(
            db,
            self.user_id,
            self.present,
            Some(self.said),
            self.at_most,
            &unified::Priming::default(),
            1.0,
        ))
        .await?;
        Ok(recalled)
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::brought_to_mind(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::read(got, |brought| Read::Brought(brought.clone())))
    }
}

/// [`BroughtToMind`], the memories themselves, of `kinds`.
pub(crate) struct MemoriesBroughtToMind<'a> {
    pub user_id: i32,
    pub present: &'a Audience,
    pub said: &'a str,
    pub kinds: &'a [MemoryKind],
    pub at_most: usize,
}

impl Want for MemoriesBroughtToMind<'_> {
    type Got = Result<Vec<MemoryRecord>, DbErr>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let (recalled, _) = unified::quietly(unified::recall_primed(
            db,
            self.user_id,
            self.present,
            Some(self.said),
            self.kinds,
            self.at_most,
            &Default::default(),
            1.0,
        ))
        .await?;
        Ok(recalled)
    }

    fn wanted(&self) -> Option<Wanted> {
        reads_nodes::reminded_of(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::reminded(got))
    }
}

/// What she said of herself that `talk` brings to mind; none when it cannot
/// be read.
pub(crate) struct SaidOfHerself<'a> {
    pub present: &'a Audience,
    pub talk: &'a str,
    pub at_most: usize,
}

impl Want for SaidOfHerself<'_> {
    type Got = Vec<myriad_merope::own_said::Recalled>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        store::said_of_herself(db, self.present, self.talk, self.at_most).await
    }

    fn wanted(&self) -> Option<Wanted> {
        Some(reads::said_of_herself(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::said(got))
    }
}
