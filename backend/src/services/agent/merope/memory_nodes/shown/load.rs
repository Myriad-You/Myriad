//! Reading one account's one audience as she may be shown it
//! ([`super::Shown`]): the heads, every version of what stands or ended on
//! them, and the memory rows they name. Only the reads are here; how what
//! was read is sorted and said is in [`super`] and `recall`.

use std::collections::{BTreeSet, HashMap, HashSet};

use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseBackend, EntityTrait, QueryFilter, Statement};
use serde_json::Value;

use super::super::{Error, known};
use super::{Node, STOOD_CHARS, Shown, cited, latest_of, named_by, sort_entries};
use crate::models::entities::agent_memories;

/// Of the items of 「现在」 on `heads` (node id first, head last): every
/// memory any version of each ever rested on, and of an ended one the
/// words it stood in. One read, of those nodes and items only; a version
/// forgotten (a stub, no body) gives nothing. A node gone into another
/// keeps its rows under its old id: nothing is found for it, and its ended
/// line says only that it is no longer as it stood.
#[allow(clippy::type_complexity)]
async fn versions<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    heads: &[(String, Option<String>, Option<String>, String, Value)],
) -> Result<
    (
        HashMap<(String, String), Vec<String>>,
        HashMap<(String, String), String>,
    ),
    Error,
> {
    let items = |head: &Value| -> Vec<(String, Value)> {
        head["standing"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(item, held)| (item.clone(), held.clone()))
            .collect()
    };
    let nodes: Vec<String> = heads
        .iter()
        .filter(|head| !items(&head.4).is_empty())
        .map(|head| head.0.clone())
        .collect();
    let names: BTreeSet<String> = heads
        .iter()
        .flat_map(|head| items(&head.4))
        .map(|(item, _)| item)
        .collect();
    let (mut grounds, mut stood) = (HashMap::new(), HashMap::new());
    if nodes.is_empty() {
        return Ok((grounds, stood));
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
    // Each version by its row: its node and item, and its body.
    let mut by_row: HashMap<String, (String, String, Value)> = HashMap::new();
    for row in &rows {
        let Some(body) = row.try_get::<Option<Value>>("", "body")? else {
            continue;
        };
        let Some(item) = body["item"].as_str().map(str::to_string) else {
            continue;
        };
        let node: String = row.try_get("", "node_id")?;
        let rests_on: &mut Vec<String> = grounds.entry((node.clone(), item.clone())).or_default();
        for id in cited(&body["because"]) {
            if !rests_on.contains(&id) {
                rests_on.push(id);
            }
        }
        by_row.insert(row.try_get("", "row_id")?, (node, item, body));
    }
    // What an ended item stood in: the version its ending names as the one
    // it was written over (`base`), not whichever was written last.
    for (node, _, _, _, head) in heads {
        for (item, held) in items(head) {
            if held["value"]["ended"].as_bool() != Some(true) {
                continue;
            }
            let over = held["row"]
                .as_str()
                .and_then(|row| by_row.get(row))
                .map(|(_, _, ending)| ending["base"].clone())
                .unwrap_or_default();
            let was = over
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| by_row.get(row.as_str()?))
                .filter(|(on, of, body)| {
                    on == node && *of == item && body["ended"].as_bool() != Some(true)
                })
                .filter_map(|(_, _, body)| body["text"].as_str().map(str::trim))
                .find(|text| !text.is_empty());
            if let Some(was) = was {
                let cut: String = was.chars().take(STOOD_CHARS).collect();
                let was = if cut.len() < was.len() {
                    format!("{cut}…")
                } else {
                    cut
                };
                stood.insert((node.clone(), item), was);
            }
        }
    }
    Ok((grounds, stood))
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
    let (grounds, stood) = versions(db, user_id, audience, &heads).await?;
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
    Ok(Shown {
        nodes,
        memories,
        learned,
        taken_back,
        stood,
        grounds,
        kept,
        replaced,
    })
}
