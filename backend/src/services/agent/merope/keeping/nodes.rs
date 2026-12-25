//! Her nodes, and what stands on them, read for a going over.

use std::collections::{BTreeMap, HashMap, HashSet};

use myriad_memory::keep::pass::Read;
use myriad_nodes::{
    entries,
    stands::{self, DueNodeIn, StandingRowIn},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::Value;

use super::port::Want;
use super::{reads, reads_nodes, tape};
use crate::services::agent::merope::memory_nodes::{
    Error, hidden, known, placements, placing, read, share,
};

/// The nodes of `user_id`'s `audience`, as what places and sorts is shown
/// them.
pub(crate) struct KnownNodes<'a> {
    pub user_id: i32,
    pub audience: &'a str,
}

impl Want for KnownNodes<'_> {
    type Got = Result<Vec<known::Known>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        known::known(db, self.user_id, self.audience).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        Some(reads::her_nodes(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::nodes(got))
    }
}

/// The stretch `lines` of `user_id`'s private talk placed on her nodes: the
/// ones its spans are on ([`placing::place`]).
pub(crate) struct Place<'a> {
    pub user_id: i32,
    pub site_owner: Option<i32>,
    pub lines: &'a [placing::Line],
}

impl Want for Place<'_> {
    type Got = Vec<String>;

    const THROUGH: bool = true;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        placing::place(db, self.user_id, self.site_owner, self.lines).await
    }
}

/// Where `node` is now: itself, or what it went into; none once it is gone.
pub(crate) struct Landing<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub node: &'a str,
}

impl Want for Landing<'_> {
    type Got = Result<Option<String>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        known::landing(db, self.user_id, self.audience, self.node).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        Some(reads::landing(self))
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::landed(got))
    }
}

/// The heads of all the nodes of `user_id`'s `audience`.
pub(crate) struct Heads<'a> {
    pub user_id: i32,
    pub audience: &'a str,
}

impl Want for Heads<'_> {
    type Got = Result<Vec<read::Head>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        read::heads(db, self.user_id, self.audience, None).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::heads(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::headed(got))
    }
}

/// One node as it is folded here.
pub(crate) struct FoldedNode<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub node: &'a str,
}

impl Want for FoldedNode<'_> {
    type Got = Result<Option<Value>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        read::node(db, self.user_id, self.audience, self.node).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::folded_node(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::folded(got))
    }
}

/// [`FoldedNode`], of each of `nodes`, by id, in one read.
pub(crate) struct FoldedNodes<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub nodes: &'a [String],
}

impl Want for FoldedNodes<'_> {
    type Got = Result<HashMap<String, Value>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        read::nodes(db, self.user_id, self.audience, self.nodes).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::folded_nodes(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::all_folded(got))
    }
}

/// Where a memory was put, if it was.
pub(crate) struct PlacementOf<'a> {
    pub memory: &'a str,
}

impl Want for PlacementOf<'_> {
    type Got = Result<Option<placements::Placement>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        placements::placement(db, self.memory).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::place_of(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::placed(got))
    }
}

/// Where the memory `memory` replaced was put, if it was.
pub(crate) struct PlacementReplaced<'a> {
    pub memory: &'a str,
}

impl Want for PlacementReplaced<'_> {
    type Got = Result<Option<entries::Placement>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let row = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT p.how, p.node_id FROM agent_memories m \
                 JOIN agent_node_placements p ON p.memory_id = m.id \
                 WHERE m.superseded_by = $1 ORDER BY p.decided_at DESC LIMIT 1",
                [self.memory.into()],
            ))
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let how: String = row.try_get("", "how")?;
        let node: Option<String> = row.try_get("", "node_id")?;
        Ok(match (how.as_str(), node) {
            ("about", _) => Some(entries::Placement::AboutThem),
            ("node", Some(node)) => Some(entries::Placement::Node { node }),
            _ => Some(entries::Placement::Nowhere),
        })
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::place_before(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::placed_before(got))
    }
}

/// Of `refs` (`message:<id>`), those already in a span or the inbox of
/// `user_id`'s `audience`, with the node of the span (none: the inbox).
pub(crate) struct OnNodes<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub refs: &'a [String],
}

impl Want for OnNodes<'_> {
    type Got = Result<BTreeMap<String, Option<String>>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT r.node_id, cited.ref FROM agent_node_rows r \
                 CROSS JOIN LATERAL jsonb_array_elements_text( \
                   CASE WHEN r.body = '' THEN '[]'::jsonb \
                        ELSE COALESCE((r.body::jsonb)->'refs', '[]'::jsonb) END) AS cited(ref) \
                 WHERE r.user_id = $1 AND r.audience = $2 AND r.kind = 'node.span' \
                   AND cited.ref = ANY($3) \
                 UNION ALL \
                 SELECT NULL, cited.ref FROM agent_node_inbox i \
                 CROSS JOIN LATERAL jsonb_array_elements_text(i.item->'refs') AS cited(ref) \
                 WHERE i.user_id = $1 AND i.audience = $2 AND cited.ref = ANY($3)",
                [
                    self.user_id.into(),
                    self.audience.into(),
                    self.refs.to_vec().into(),
                ],
            ))
            .await?;
        let mut out = BTreeMap::new();
        for row in rows {
            let node: Option<String> = row.try_get("", "node_id")?;
            let reference: String = row.try_get("", "ref")?;
            let held = out.entry(reference).or_insert(None);
            if held.is_none() {
                *held = node;
            }
        }
        Ok(out)
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads::on_nodes(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads::there(got))
    }
}

/// The name a person's own node goes by ([`person_name`]).
pub(crate) struct PersonName {
    pub user_id: i32,
}

impl Want for PersonName {
    type Got = Result<String, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        person_name(db, self.user_id).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::their_name(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::named(got))
    }
}

/// The name a person's own node goes by: the name they chose to be shown
/// by, else their account name.
pub(crate) async fn person_name<C: ConnectionTrait>(db: &C, user_id: i32) -> Result<String, Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT display_name, username FROM users WHERE id = $1",
            [user_id.into()],
        ))
        .await?;
    let named = |column: &str| {
        row.as_ref()
            .and_then(|row| row.try_get::<Option<String>>("", column).ok().flatten())
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
    };
    Ok(named("display_name")
        .or_else(|| named("username"))
        .unwrap_or_else(|| format!("user {user_id}")))
}

/// What stands on each of `nodes` ([`standing_on`]).
pub(crate) struct StandingOn<'a> {
    pub user_id: i32,
    pub audience: &'a str,
    pub nodes: &'a [String],
}

impl Want for StandingOn<'_> {
    type Got = Result<Vec<DueNodeIn>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        standing_on(db, self.user_id, self.audience, self.nodes).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::standing_on(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::stands(got))
    }
}

/// Each of `nodes` (of `owner`'s `audience`) with the authors and items of
/// its 「现在」 rows, each once, ended ones too: her line on a repository
/// is hers but no one's life, and only the core tells them apart. A
/// forgotten row (a stub, its body gone) stands for nothing, nor does one
/// hidden as resting on a memory they took back ([`hidden`]).
pub(crate) async fn standing_on<C: ConnectionTrait>(
    db: &C,
    owner: i32,
    audience: &str,
    nodes: &[String],
) -> Result<Vec<DueNodeIn>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT row_id, node_id, author, \
             CASE WHEN body LIKE '{%' THEN body::jsonb->>'item' END AS item FROM agent_node_rows \
             WHERE user_id = $1 AND audience = $2 AND kind = $3 AND body <> '' \
             AND node_id = ANY($4)",
            [
                owner.into(),
                audience.into(),
                stands::KIND.into(),
                nodes.to_vec().into(),
            ],
        ))
        .await?;
    let mut on: Vec<DueNodeIn> = nodes
        .iter()
        .map(|node| DueNodeIn {
            node: node.clone(),
            standing: Vec::new(),
        })
        .collect();
    let hidden = if rows.is_empty() {
        Default::default()
    } else {
        hidden::going_of(db, owner, audience).await?
    };
    let mut seen = HashSet::new();
    for row in &rows {
        let id: String = row.try_get("", "row_id")?;
        let node: String = row.try_get("", "node_id")?;
        let author: String = row.try_get("", "author")?;
        let item: Option<String> = row.try_get("", "item")?;
        if hidden.contains(&id) || !seen.insert((node.clone(), author, item)) {
            continue;
        }
        let standing = StandingRowIn {
            author: row.try_get("", "author")?,
            item: row.try_get("", "item")?,
        };
        if let Some(due) = on.iter_mut().find(|due| due.node == node) {
            due.standing.push(standing);
        }
    }
    Ok(on)
}

/// Of `memories`, those still held: not replaced, faded or let go.
pub(crate) struct StillHeld {
    pub memories: Vec<String>,
}

impl Want for StillHeld {
    type Got = Result<HashSet<String>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        known::held(db, self.memories).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::still_held(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::held(got))
    }
}

/// When each of `memories` was learned, in microseconds.
pub(crate) struct LearnedOn {
    pub memories: Vec<String>,
}

impl Want for LearnedOn {
    type Got = Result<HashMap<String, i64>, Error>;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        known::learned(db, self.memories).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::learned_on(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(reads_nodes::learned(got))
    }
}

/// How a 「现在」 row of `owner`'s is written now: shared, or kept here.
pub(crate) struct SyncNow {
    pub owner: i32,
}

impl Want for SyncNow {
    type Got = myriad_nodes::Sync;

    async fn met(self, db: &DatabaseConnection) -> Self::Got {
        share::sync_for(db, self.owner).await
    }

    fn wanted(&self) -> Option<tape::Wanted> {
        reads_nodes::sync_now(self)
    }

    fn as_read(got: &Self::Got) -> Option<Read> {
        Some(Read::Sync(got.clone()))
    }
}
