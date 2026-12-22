//! Forgetting on her nodes what goes with a forgotten memory (decision D7):
//! its entries, the spans and inbox items whose words were forgotten with
//! it (the lines `memory::origins` deletes), the versions of her views,
//! of what is not wrapped up and of how their life stands (「现在」) that
//! rest on either (one resting on several goes when any of them does: its
//! words may carry what was forgotten), and a topic she started that
//! holds no entry any more, for its name can say as much as what was on it
//! (the rule the old topic tables keep, `migrations/topic_nodes.sql`). An
//! intent resting on anything forgotten here goes too, with what the site
//! kept of the instruction ([`super::intent_grounds`]).
//!
//! The core forgets a whole node (a `forget` row about `node:<id>`) or one
//! row of it (about `row:<id>`), and every fold reads both. Here each entry
//! or span is forgotten by a forget of its row, so another side holding it
//! forgets it as well once her nodes sync, and becomes the core's stub of
//! it at once (`Row::stub`: no payload, marked forgotten, its place in the
//! log kept) with its body taken away, which is what a forget makes of a
//! row on every side; a forgotten node's rows become stubs too, so no word
//! of it is kept.
//!
//! Forgetting is the person's own act (`owner` rows, no pen needed), runs
//! in the forgetting's own transaction under each audience's lock.

use std::collections::{BTreeMap, BTreeSet};

use myriad_nodes::Kind;
use myriad_persona_log::{
    Row,
    row::{Author, LOG_VERSION, Replicate},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

use super::intent_grounds::{self, Gone};
use super::{Error, heads, inbox, logged, write};
use crate::services::her_log::{self, NODE};

#[path = "taken_back_lines.rs"]
mod lines;
#[path = "taken_back.rs"]
mod taken_back;
pub(crate) use lines::hide_lines_let_go;
#[cfg(test)]
pub(crate) use taken_back::left_to_sweep_holds;
use taken_back::of_a_life;
pub(super) use taken_back::resting_on_what_went;
pub(crate) use taken_back::{
    Failures, before_reading, failures, forget_taken_back, hide_taken_back, lock_for_taken_back,
    taken_back_here,
};
pub(crate) use taken_back::{error_kind, sweep_again};

/// The kinds of row forgotten with a memory they cite.
pub(super) const OF_A_MEMORY: &[&str] = &[
    "node.entry",
    "node.span",
    "node.view_changed",
    "node.open_item",
    "node.standing",
];
/// Those hidden with a line of theirs that went with a memory they took
/// back: not a fact, which may be another that line told her.
pub(super) const OF_A_LINE: &[&str] = &[
    "node.span",
    "node.view_changed",
    "node.open_item",
    "node.standing",
];

/// The rows of `kinds` citing any of `refs`: entries and spans by their
/// references, her views, what is not wrapped up and how their life stands
/// (「现在」) by what they rest on (`because`); each with its account,
/// audience and node.
pub(super) async fn citing<C: ConnectionTrait>(
    db: &C,
    refs: &[String],
    kinds: &[&str],
) -> Result<Vec<(i32, String, String, String)>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT DISTINCT r.user_id, r.audience, r.node_id, r.row_id FROM agent_node_rows r \
             CROSS JOIN LATERAL jsonb_array_elements_text( \
               CASE WHEN r.body = '' THEN '[]'::jsonb \
                    ELSE COALESCE((r.body::jsonb)->(CASE \
                      WHEN r.kind IN ('node.view_changed', 'node.open_item', 'node.standing') THEN 'because' \
                      ELSE 'refs' END), '[]'::jsonb) END) AS cited(ref) \
             WHERE r.kind = ANY($2) AND cited.ref = ANY($1)",
            [
                refs.to_vec().into(),
                kinds
                    .iter()
                    .map(|kind| kind.to_string())
                    .collect::<Vec<_>>()
                    .into(),
            ],
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("", "user_id")?,
                row.try_get("", "audience")?,
                row.try_get("", "node_id")?,
                row.try_get("", "row_id")?,
            ))
        })
        .collect()
}

/// The kinds of row that are versions of an item, each written on the
/// ones before it (its `base`): her views, what is not wrapped up, how
/// their life stands, and a head field (a summary, …).
const VERSIONED: &[&str] = &[
    "node.view_changed",
    "node.open_item",
    "node.standing",
    "node.revised",
];

/// `doomed` (row ids of `kept`) and every version that rests on an entry
/// or a span among them, or on one forgotten before: what her upkeep writes (a summary sentence, a
/// view, what is not wrapped up) names its evidence by row (`entry:<row>`,
/// `span:<row>`), not by the memory, and its words were written from it.
pub(super) fn resting_on(kept: &[heads::KeptRow], doomed: BTreeSet<String>) -> BTreeSet<String> {
    // What goes now, and what went before: a version a forgetting before
    // this one left resting on an entry it took.
    let evidence: BTreeSet<String> = kept
        .iter()
        .filter(|kept| doomed.contains(&kept.row.id) || kept.row.forgotten)
        .filter_map(|kept| match kept.row.kind.as_str() {
            "node.entry" => Some(format!("entry:{}", kept.row.id)),
            "node.span" => Some(format!("span:{}", kept.row.id)),
            _ => None,
        })
        .collect();
    if evidence.is_empty() {
        return doomed;
    }
    let names = |because: &serde_json::Value| {
        because.as_array().is_some_and(|ids| {
            ids.iter()
                .any(|id| id.as_str().is_some_and(|id| evidence.contains(id)))
        })
    };
    let more: Vec<String> = kept
        .iter()
        .filter(|kept| VERSIONED.contains(&kept.row.kind.as_str()))
        .filter(|kept| {
            kept.body
                .as_deref()
                .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                .is_some_and(|body| {
                    names(&body["because"])
                        || body["value"].as_array().is_some_and(|sentences| {
                            sentences.iter().any(|sentence| names(&sentence["because"]))
                        })
                })
        })
        .map(|kept| kept.row.id.clone())
        .collect();
    let mut doomed = doomed;
    doomed.extend(more);
    doomed
}

/// `doomed` (row ids of `kept`) and every version written on one of them,
/// however far down: its words were written from what goes, so they go
/// too, and the item stands again as it was before the first of them.
pub(super) fn written_on(
    kept: &[heads::KeptRow],
    mut doomed: BTreeSet<String>,
) -> BTreeSet<String> {
    loop {
        let more: Vec<String> = kept
            .iter()
            .filter(|kept| {
                !doomed.contains(&kept.row.id) && VERSIONED.contains(&kept.row.kind.as_str())
            })
            .filter(|kept| {
                kept.body
                    .as_deref()
                    .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                    .and_then(|body| body.get("base").cloned())
                    .and_then(|base| base.as_array().cloned())
                    .is_some_and(|base| {
                        base.iter()
                            .any(|row| row.as_str().is_some_and(|row| doomed.contains(row)))
                    })
            })
            .map(|kept| kept.row.id.clone())
            .collect();
        if more.is_empty() {
            return doomed;
        }
        doomed.extend(more);
    }
}

/// `gone` (row ids of `kept`) and every version of a life written on one of
/// them, however far down ([`written_on`], only through [`of_a_life`]).
fn written_on_a_life(kept: &[heads::KeptRow], mut gone: BTreeSet<String>) -> BTreeSet<String> {
    loop {
        let more: Vec<String> = kept
            .iter()
            .filter(|kept| {
                !gone.contains(&kept.row.id) && of_a_life(&kept.row.kind, kept.body.as_deref())
            })
            .filter(|kept| {
                kept.body
                    .as_deref()
                    .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                    .and_then(|body| body.get("base").cloned())
                    .and_then(|base| base.as_array().cloned())
                    .is_some_and(|base| {
                        base.iter()
                            .any(|row| row.as_str().is_some_and(|row| gone.contains(row)))
                    })
            })
            .map(|kept| kept.row.id.clone())
            .collect();
        if more.is_empty() {
            return gone;
        }
        gone.extend(more);
    }
}

/// Rows of `user_id` made stubs: no payload, no body.
pub(super) async fn stub<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    rows: &[Row],
) -> Result<(), Error> {
    // A forget is never a stub: it holds no words.
    for row in rows
        .iter()
        .filter(|row| !row.forgotten && row.payload.is_some())
    {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_node_rows SET body = '', envelope = $3 WHERE user_id = $1 AND row_id = $2",
            [
                user_id.into(),
                row.id.clone().into(),
                row.stub().to_value().into(),
            ],
        ))
        .await?;
    }
    Ok(())
}

/// What a forget names: a whole node, or one row on it.
pub(super) enum Forgets<'a> {
    Node,
    Row(&'a str),
}

/// The person's forget of `node`, or of one row on it, in `user_id`'s
/// `audience`, kept as a row (filed under `node`).
pub(super) async fn forget_one<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    node: &str,
    what: Forgets<'_>,
) -> Result<(), Error> {
    // What was noted of what goes: the node's items, or the item of a
    // version (read before it is stubbed).
    match what {
        Forgets::Node => super::kept::forget_node(db, user_id, audience, node).await?,
        Forgets::Row(row) => super::kept::row_forgotten(db, user_id, audience, row).await?,
    }
    let (source, object) = match what {
        Forgets::Node => ("forget".to_string(), format!("node:{node}")),
        Forgets::Row(row) => (
            format!("{}:{row}", myriad_persona_log::kinds::ROW),
            format!("{}:{row}", myriad_persona_log::kinds::ROW),
        ),
    };
    let id = myriad_nodes::entries::row_id_from("forget", node, &source, "");
    // The same forget again: kept already, and no count is taken for it.
    // Asked under the audience's lock, so two at once do not both write.
    write::lock(db, user_id, audience).await?;
    let known = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS one FROM agent_node_rows WHERE user_id = $1 AND row_id = $2",
            [user_id.into(), id.clone().into()],
        ))
        .await?;
    if known.is_some() {
        return Ok(());
    }
    // In an audience her log keeps, while she syncs it, the forget goes
    // into the log too, after what is not in it yet (`logged`).
    let into_log = logged::into_log(db, user_id, audience).await?;
    if let Some(owner) = &into_log {
        // The log's lock before the server's clock (`write`).
        her_log::store::lock_audience(db, user_id, audience).await?;
        logged::catch_up(db, her_log::keys::root(), owner, audience).await?;
    }
    let hlc = her_log::store::next_rev(db).await?;
    let count = match &into_log {
        Some(_) => her_log::store::own_count(db, user_id, audience).await?,
        None => write::last_count(db, user_id, audience).await? + 1,
    };
    let row = Row {
        version: LOG_VERSION,
        id,
        origin: NODE.to_string(),
        author: Author::Owner,
        epoch: None,
        dseq: Some(count),
        hlc,
        audience: audience.to_string(),
        subject: None,
        object,
        kind: "forget".to_string(),
        payload: None,
        replicate: Replicate::Shared,
        forgotten: false,
        to: None,
        takes: Vec::new(),
    };
    row.check()
        .map_err(|_| Error::Refused("a forget's envelope does not check".into()))?;
    let at = chrono::DateTime::from_timestamp_millis(row.hlc.wall_ms as i64)
        .ok_or_else(|| Error::Refused("a row's clock is out of range".into()))?
        .fixed_offset();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_node_rows (user_id, audience, node_id, row_id, kind, body, said_by, \
         author, at, hlc, origin, dseq, epoch, envelope) \
         VALUES ($1, $2, $3, $4, 'forget', '', '[]'::jsonb, 'owner', $5, $6, $7, $8, NULL, $9) \
         ON CONFLICT (user_id, row_id) DO NOTHING",
        [
            user_id.into(),
            audience.into(),
            node.into(),
            row.id.clone().into(),
            at.into(),
            row.hlc.to_string().into(),
            row.origin.clone().into(),
            (count as i64).into(),
            row.to_value().into(),
        ],
    ))
    .await?;
    if let Some(owner) = &into_log {
        her_log::store::keep_own(db, her_log::keys::root(), owner, &row, None).await?;
    }
    Ok(())
}

/// Whether `node` is a topic she started that holds nothing any more: no
/// entry, no span, nothing standing on it and nothing waiting to be done
/// from it. Not one whose key is a rule's own (`child`): forgotten whole, it
/// would never come back under it, and what comes to it next would go
/// nowhere.
pub(super) fn empty_topic(node: &myriad_nodes::Node) -> bool {
    !node.forgotten
        && node.absorbed_into.is_none()
        && node.entries.is_empty()
        && node.spans.is_empty()
        && node.views.is_empty()
        && node.open.is_empty()
        && node.standing.is_empty()
        && !node
            .key
            .as_deref()
            .is_some_and(|key| key == super::child::CHATS_KEY || key.starts_with("repo:"))
        && !node
            .intents
            .values()
            .any(|intent| intent.current.value.status == myriad_nodes::body::IntentStatus::Waiting)
        && node.created_by == Some(Author::Her)
        && node
            .kind
            .as_ref()
            .is_some_and(|kind| kind.current.value.kind == Kind::Topic)
}

/// How grounds name the memories `memories` (ids) and the lines `lines`
/// (`agent_messages.id`).
pub(super) fn refs_of(memories: &[String], lines: &[i32]) -> Vec<String> {
    memories
        .iter()
        .map(|id| format!("{}{id}", myriad_nodes::body::MEMORY_REF))
        .chain(lines.iter().map(|id| format!("message:{id}")))
        .collect()
}

/// Takes, in one order, every lock forgetting `memories` and `lines` on her
/// nodes takes, with those of `also`: each audience's node lock, by account
/// and name, then her log's of those her log keeps, by name. Before any row
/// of it is written, and before the server's clock, which a forget written
/// into her log takes: a lock asked for after the clock waits on a writer
/// that holds it and waits for the clock (`persona_sync::lease::order`).
pub(crate) async fn lock_ahead<C: ConnectionTrait>(
    db: &C,
    memories: &[String],
    lines: &[i32],
    also: impl IntoIterator<Item = (i32, String)>,
) -> Result<(), Error> {
    let refs = refs_of(memories, lines);
    let mut at: BTreeSet<(i32, String)> = also.into_iter().collect();
    if !refs.is_empty() {
        for (user_id, audience, _, _) in citing(db, &refs, OF_A_MEMORY).await? {
            at.insert((user_id, audience));
        }
        at.extend(intent_grounds::citing(db, &refs).await?);
    }
    let mut logs = BTreeSet::new();
    for (user_id, audience) in &at {
        write::lock(db, *user_id, audience).await?;
        if logged::into_log(db, *user_id, audience).await?.is_some() {
            logs.insert((*user_id, audience.clone()));
        }
    }
    for (user_id, audience) in &logs {
        her_log::store::lock_audience(db, *user_id, audience).await?;
    }
    Ok(())
}

/// Forgets on her nodes what goes with the memories `memories` (ids) and
/// the lines `lines` (`agent_messages.id`) being forgotten, on `db`'s
/// transaction ([module docs](self)). Every lock it takes first
/// ([`lock_ahead`]), then the rows.
pub(crate) async fn forget<C: ConnectionTrait>(
    db: &C,
    memories: &[String],
    lines: &[i32],
) -> Result<(), Error> {
    let refs = refs_of(memories, lines);
    if refs.is_empty() {
        return Ok(());
    }
    lock_ahead(db, memories, lines, []).await?;
    inbox::forget_citing(db, &refs).await?;
    // What they showed to still hold goes too.
    super::kept::forget(db, memories).await?;
    let mut by_audience: BTreeMap<(i32, String), (BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    for (user_id, audience, node, row) in citing(db, &refs, OF_A_MEMORY).await? {
        let (nodes, rows) = by_audience.entry((user_id, audience)).or_default();
        nodes.insert(node);
        rows.insert(row);
    }
    for at in intent_grounds::citing(db, &refs).await? {
        by_audience.entry(at).or_default();
    }
    let lines: Vec<String> = lines.iter().map(i32::to_string).collect();
    for ((user_id, audience), (nodes, cited)) in by_audience {
        let gone = Gone {
            memories: memories.to_vec(),
            lines: lines.clone(),
            ..Gone::default()
        };
        forget_rows(db, user_id, &audience, &nodes, cited, gone).await?;
    }
    intent_grounds::instructions_of(db, &refs).await
}

/// Forgets `cited` (rows of `user_id`'s `audience`, on `nodes`) with what
/// rests on them or was written on them, then a topic of `nodes` they
/// leave empty; the audience's heads refreshed. Her intents resting on them
/// or on `gone`, what is forgotten with them, go as well.
async fn forget_rows<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    nodes: &BTreeSet<String>,
    cited: BTreeSet<String>,
    mut gone: Gone,
) -> Result<(), Error> {
    let audience = audience.to_string();
    write::lock(db, user_id, &audience).await?;
    let kept = heads::rows_of(db, user_id, &audience).await?;
    // A version forgotten before still takes a version of a life written on
    // it since (an answer in flight as it went); never a rule's row or her
    // line on a repository, which a device under another grant writes on
    // one a grant removed took (`forget_named`).
    let gone_before: BTreeSet<String> = kept
        .iter()
        .filter(|kept| kept.row.forgotten && VERSIONED.contains(&kept.row.kind.as_str()))
        .map(|kept| kept.row.id.clone())
        .collect();
    let mut cited = written_on(&kept, resting_on(&kept, cited));
    cited.extend(written_on_a_life(&kept, gone_before.clone()));
    let mut doomed: Vec<Row> = kept
        .iter()
        .filter(|kept| cited.contains(&kept.row.id) && !gone_before.contains(&kept.row.id))
        .map(|kept| kept.row.clone())
        .collect();
    gone.pieces = Gone::of(&kept, &cited).pieces;
    let intents = intent_grounds::resting(db, user_id, &audience, &kept, &gone).await?;
    for row in doomed.iter().filter(|row| !row.forgotten) {
        forget_one(
            db,
            user_id,
            &audience,
            &row_node(row),
            Forgets::Row(&row.id),
        )
        .await?;
    }
    intent_grounds::forget(db, user_id, &audience, &kept, &intents).await?;
    doomed.extend(intents);
    stub(db, user_id, &doomed).await?;
    // What held them: the nodes they were written on, or went into.
    let folded = heads::fold_rows(&heads::rows_of(db, user_id, &audience).await?)?;
    let mut holders: BTreeSet<String> = nodes.clone();
    for node in &folded.nodes {
        if nodes.contains(&node.id)
            && let Some(into) = &node.absorbed_into
        {
            holders.insert(into.into.clone());
            holders.insert(myriad_nodes::node_id(&audience, &into.into).unwrap_or_default());
        }
    }
    // Forgotten with a node before, and its words left here: what names what
    // goes now loses them.
    let named = intent_grounds::forgotten_naming(&kept, &folded, &gone);
    stub(db, user_id, &named).await?;
    let emptied: BTreeSet<String> = folded
        .nodes
        .iter()
        .filter(|node| holders.contains(&node.id) && empty_topic(node))
        .map(|node| node.id.clone())
        .collect();
    for node in &emptied {
        forget_one(db, user_id, &audience, node, Forgets::Node).await?;
    }
    if !emptied.is_empty() {
        let kept = heads::rows_of(db, user_id, &audience).await?;
        let mut gone = rows_gone(&kept, &emptied)?;
        intent_grounds::forget_with(db, user_id, &audience, &kept, &mut gone).await?;
        stub(db, user_id, &gone).await?;
    }
    let folded = heads::fold_rows(&heads::rows_of(db, user_id, &audience).await?)?;
    heads::refresh(db, user_id, &audience, &folded).await?;
    Ok(())
}

/// The node a row is about, without `node:`.
pub(super) fn row_node(row: &Row) -> String {
    row.object
        .strip_prefix("node:")
        .unwrap_or(&row.object)
        .to_string()
}

/// Whether a kept row's body names `reference` in `because` or `refs`.
fn names(kept: &heads::KeptRow, reference: &str) -> bool {
    kept.body
        .as_deref()
        .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .is_some_and(|body| myriad_nodes::sessions::names_session(&body, reference))
}

/// Forgets for good, in `user_id`'s `audience`, everything that names
/// `reference` (a device's grant to tell her of its sessions): a node whose
/// key is `whole` that such a row is on goes whole, every other
/// row that names it goes alone. A node it only added to stays, with what
/// it holds of anything else: a forgotten node never comes back under its
/// key, and a repository is one whole for every grant. The person's own
/// act, as any forget: no pen.
pub(crate) async fn forget_named<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    reference: &str,
    whole: impl Fn(&str) -> bool,
) -> Result<(), Error> {
    write::lock(db, user_id, audience).await?;
    let kept = heads::rows_of(db, user_id, audience).await?;
    let folded = heads::fold_rows(&kept)?;
    let key_of = |node: &str| {
        folded
            .nodes
            .iter()
            .find(|folded| folded.id == node)
            .and_then(|folded| folded.key.clone())
            .unwrap_or_default()
    };
    let mut wholes: BTreeSet<String> = BTreeSet::new();
    let mut alone: Vec<Row> = Vec::new();
    for kept in kept
        .iter()
        .filter(|kept| !kept.row.forgotten && names(kept, reference))
    {
        let node = row_node(&kept.row);
        if whole(&key_of(&node)) {
            wholes.insert(node);
        } else {
            alone.push(kept.row.clone());
        }
    }
    for row in &alone {
        forget_one(db, user_id, audience, &row_node(row), Forgets::Row(&row.id)).await?;
    }
    forget_wholes(db, user_id, audience, &wholes, alone).await?;
    let folded = heads::fold_rows(&heads::rows_of(db, user_id, audience).await?)?;
    heads::refresh(db, user_id, audience, &folded).await?;
    Ok(())
}

/// Forgets for good, in `user_id`'s `audience`, each of `nodes` whole: for
/// nodes whose key can never come again (a removed device's folders).
pub(crate) async fn forget_nodes<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    nodes: &BTreeSet<String>,
) -> Result<(), Error> {
    if nodes.is_empty() {
        return Ok(());
    }
    write::lock(db, user_id, audience).await?;
    forget_wholes(db, user_id, audience, nodes, Vec::new()).await?;
    let folded = heads::fold_rows(&heads::rows_of(db, user_id, audience).await?)?;
    heads::refresh(db, user_id, audience, &folded).await?;
    Ok(())
}

/// The rows of `kept` that go with the nodes `nodes`, forgotten whole by
/// forgets among them: their own, and those of what went into them.
pub(super) fn rows_gone(
    kept: &[heads::KeptRow],
    nodes: &BTreeSet<String>,
) -> Result<Vec<Row>, Error> {
    let folded = heads::fold_rows(kept)?;
    Ok(kept
        .iter()
        .filter(|kept| {
            nodes.contains(&row_node(&kept.row)) || folded.stubbed.contains(&kept.row.id)
        })
        .map(|kept| kept.row.clone())
        .collect())
}

/// Forgets each of `nodes` whole: a forget of the node, its rows stubs, as
/// are `alone` (rows forgotten by forgets of their own already). Her intents
/// resting on either go too.
async fn forget_wholes<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    audience: &str,
    nodes: &BTreeSet<String>,
    alone: Vec<Row>,
) -> Result<(), Error> {
    if nodes.is_empty() && alone.is_empty() {
        return Ok(());
    }
    for node in nodes {
        forget_one(db, user_id, audience, node, Forgets::Node).await?;
    }
    let kept = heads::rows_of(db, user_id, audience).await?;
    let mut going = alone;
    going.extend(rows_gone(&kept, nodes)?);
    intent_grounds::forget_with(db, user_id, audience, &kept, &mut going).await?;
    stub(db, user_id, &going).await
}
