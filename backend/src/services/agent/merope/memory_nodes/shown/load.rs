//! Reading one account's one audience as she may be shown it
//! ([`super::Shown`]): the heads, every version of what stands or ended on
//! them, and the memory rows they name. Only the reads are here; how what
//! was read is sorted and said is the shared core's
//! (`myriad_memory::shown`, `myriad_memory::recall`).

use std::collections::{BTreeSet, HashMap, HashSet};

use myriad_memory::shown::{
    self as seen, Grounds, Node, Stood, Version, latest_of, named_by, sort_entries, standing_named,
};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, QueryFilter, Statement};
use serde_json::Value;

use super::super::{Error, known};
use super::Shown;
use crate::models::entities::agent_memories;

/// Of the items of 「现在」 on `heads` (node id, head): every memory any
/// version of each ever rested on, and of an ended one the words it stood
/// in (`myriad_memory::shown::versions`). One read, of those nodes and
/// items only; a version forgotten (a stub, no body) gives nothing. A node
/// gone into another keeps its rows under its old id: nothing is found for
/// it, and its ended line says only that it is no longer as it stood.
async fn versions<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    heads: &[(&str, &Value)],
) -> Result<(Grounds, Stood), Error> {
    let (nodes, names) = standing_named(heads);
    if nodes.is_empty() {
        return Ok((HashMap::new(), HashMap::new()));
    }
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT node_id, row_id, \
               (CASE WHEN body = '' THEN NULL ELSE body::jsonb END) AS body \
             FROM agent_node_rows \
             WHERE user_id = $1 AND audience = $2 AND kind = 'node.standing' \
               AND node_id = ANY($3) \
               AND (CASE WHEN body = '' THEN NULL ELSE body::jsonb->>'item' END) = ANY($4)",
            [
                user_id.into(),
                audience.into(),
                nodes.into(),
                names.into_iter().collect::<Vec<_>>().into(),
            ],
        ))
        .await?;
    let mut read = Vec::new();
    for row in &rows {
        let Some(body) = row.try_get::<Option<Value>>("", "body")? else {
            continue;
        };
        read.push(Version {
            node: row.try_get("", "node_id")?,
            row: row.try_get("", "row_id")?,
            body,
        });
    }
    Ok(seen::versions(heads, &read))
}

/// `user_id`'s `audience` as she may be shown it; `about`: the node of
/// 「关于你」 there, if it is a private talk.
pub(crate) async fn shown<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    about: Option<&str>,
) -> Result<Shown, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT node_id, kind, name, aliases, status, node FROM agent_node_heads \
             WHERE user_id = $1 AND audience = $2 ORDER BY node_id",
            [user_id.into(), audience.into()],
        ))
        .await?;
    let mut heads = Vec::new();
    // The other names each goes by, beside its head: recall matches their
    // words against them as against its name.
    let mut aliases = Vec::new();
    for row in &rows {
        heads.push((
            row.try_get::<String>("", "node_id")?,
            row.try_get::<Option<String>>("", "kind")?,
            row.try_get::<Option<String>>("", "name")?,
            row.try_get::<String>("", "status")?,
            row.try_get::<Value>("", "node")?,
        ));
        let named: Value = row.try_get("", "aliases")?;
        aliases.push(serde_json::from_value::<Vec<String>>(named).unwrap_or_default());
    }
    // Every version of what stands or ended on these heads, in one read:
    // what each ever rested on, and of an ended one the words it stood in,
    // which the head no longer keeps.
    let by_node: Vec<(&str, &Value)> = heads
        .iter()
        .map(|head| (head.0.as_str(), &head.4))
        .collect();
    let (grounds, stood) = versions(db, user_id, audience, &by_node).await?;
    let on: BTreeSet<String> = grounds.keys().map(|(node, _)| node.clone()).collect();
    let kept =
        super::super::kept::on_nodes(db, user_id, audience, on.into_iter().collect()).await?;
    let named: BTreeSet<String> = heads
        .iter()
        .flat_map(|head| named_by(&head.4))
        .chain(grounds.values().flatten().cloned())
        .chain(kept.values().flatten().cloned())
        .collect();
    // One read of every memory the heads name: held, taken back, learned.
    let named = known::named(db, named.into_iter().collect()).await?;
    let held: BTreeSet<String> = named
        .iter()
        .filter(|(_, row)| row.held)
        .map(|(id, _)| id.clone())
        .collect();
    let taken_back: HashSet<String> = named
        .iter()
        .filter(|(_, row)| row.taken_back)
        .map(|(id, _)| id.clone())
        .collect();
    let replaced: HashSet<String> = named
        .iter()
        .filter(|(_, row)| row.replaced)
        .map(|(id, _)| id.clone())
        .collect();
    let memories = if held.is_empty() {
        HashMap::new()
    } else {
        agent_memories::Entity::find()
            .filter(agent_memories::Column::Id.is_in(held.iter().cloned()))
            .all(db)
            .await?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect()
    };
    let learned = named
        .into_iter()
        .map(|(id, row)| (id, row.learned))
        .collect();
    // The site keeps none yet.
    let provenance = HashMap::new();
    let nodes = heads
        .into_iter()
        .zip(aliases)
        .map(|((id, kind, name, status, head), aliases)| {
            let gone = !known::is_live(&status);
            let (facts, heard) = if gone {
                (Vec::new(), Vec::new())
            } else {
                sort_entries(
                    &head,
                    audience,
                    about == Some(id.as_str()),
                    &held,
                    &provenance,
                )
            };
            Node {
                status: serde_json::from_value(Value::String(status)).ok(),
                latest: latest_of(&head),
                id,
                kind,
                name,
                aliases,
                gone,
                head,
                facts,
                heard,
            }
        })
        .collect();
    Ok(Shown::new(
        seen::Shown {
            nodes,
            // What is told of each row still held: made with the rows.
            held: HashMap::new(),
            learned,
            taken_back,
            stood,
            grounds,
            kept,
            replaced,
        },
        memories,
    ))
}
