//! How their life stands now (「现在」, `node.standing` in the core), written
//! from a private talk on the site. What is asked, how the answer is read
//! and the rows it makes are the core's (`myriad_nodes::stands`, the same on
//! every end); here is only what the site does around it: which facts,
//! what she recalls for each, the nodes as they are folded here, the model
//! call, and writing the rows.
//!
//! - **After a stretch is gone over** ([`after_settled`]): one call for a
//!   single fact, or one stretch batch (`standing_batch`) for multiple facts.
//! - **What she knew before stands first** ([`build`]): each node a
//!   stretch's facts are put on that has never held an item of hers, before
//!   those facts are read; by node, not by talk (the core's `build_due`).
//!   A rule's 「现在」 (where a session is `now`) is not hers, and the site
//!   owner's talk holds those from the start. A node no stretch has put a
//!   fact on since stays without one: building it at upkeep
//!   ([`build_waiting`], `super::unbuilt`) is stopped (12-07).
//! - **Kept on the site's side** (`Sync::Local`) while a side of the
//!   owner's would refuse it, written to go once every side reads it
//!   (`share::sync_for`); what was kept before goes then too
//!   (`share::share_kept`, when a side comes).
//!
//! The memory bench's trial of a kept list
//! (`memory_bench::background::state_list`) builds through [`build`] too.

use std::collections::{BTreeMap, HashMap};

use myriad_nodes::stands::{
    self, BuildDueInput, BuildInput, BuildReadInput, FactIn, KnownIn, Left, NodeIn, RowOut,
    StepInput, StepPrepared, StepReadInput,
};
use sea_orm::DatabaseConnection;

use super::{Author, Error, RowIn, facts::Fact, read, standing_batch, write};
use crate::services::agent::memory::unified::Audience;
pub(super) use crate::services::agent::merope::keeping::standing_on;
use crate::services::agent::merope::keeping::{
    self, Ask, BuiltEmpty, FoldedNode, Heads, LearnedOn, PlacementOf, StandingOn, StandingSeen,
    StandingStarted, StillHeld, SyncNow, TakenBackHere, Told, Wait, WriteNodes, Zone, at_once, wait,
    want,
};
use crate::services::her_log::pen::Thought;

/// The day of `micros` in her zone, as the core takes a day.
pub(super) fn day_of(micros: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_micros(micros).map(|at| {
        at.with_timezone(&at_once(Zone))
            .format("%Y-%m-%d")
            .to_string()
    })
}

/// Times the fast model is asked before what it was asked goes unanswered:
/// a call that failed (the provider, the network) is asked again, since
/// what it would have written is otherwise never written until the same
/// thing comes up again. An answer, even one that reads as nothing, is not.
///
/// Asked again here, after a wait, rather than kept to ask at the next
/// stretch: a fact kept for later would be one more copy for forgetting to
/// reach, and this runs behind her reply, where a wait costs nobody. As
/// many times, after as long, as a memory job is tried again
/// (`store::memory_jobs`), so a connection that dropped for half a minute is
/// waited out here as there.
const ASKED: usize = super::super::store::memory_jobs::MAX_ATTEMPTS as usize;

/// How long before asking again after the `failed`th ask failed: as long as
/// a memory job waits (`store::memory_jobs::again_in`).
fn wait_before(failed: usize) -> std::time::Duration {
    let failed = u8::try_from(failed).unwrap_or(u8::MAX);
    std::time::Duration::from_secs(
        super::super::store::memory_jobs::again_in(failed).unsigned_abs(),
    )
}

/// How writing 「现在」 went wrong since the site started, for its status:
/// calls asked again, asks that got no answer at all (what they would have
/// written is lost), answers that read as nothing, and nodes that could not
/// take their rows. Counts only, never what was asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Failures {
    pub(crate) asked_again: u64,
    pub(crate) unanswered: u64,
    pub(crate) unreadable: u64,
    pub(crate) not_written: u64,
}

pub(super) static ASKED_AGAIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) static UNANSWERED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) static UNREADABLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(super) static NOT_WRITTEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`Failures`] so far.
pub(crate) fn failures() -> Failures {
    use std::sync::atomic::Ordering::Relaxed;
    Failures {
        asked_again: ASKED_AGAIN.load(Relaxed),
        unanswered: UNANSWERED.load(Relaxed),
        unreadable: UNREADABLE.load(Relaxed),
        not_written: NOT_WRITTEN.load(Relaxed),
    }
}

pub(super) fn counted(counter: &std::sync::atomic::AtomicU64) -> u64 {
    super::stepped::tally(counter, 1);
    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// Output a step's answer may take, thinking included: at most 1,002
/// measured.
const STEP_OUTPUT: u32 = 2048;
/// Output a node's first building may take, thinking included: at most
/// 1,332 measured.
const BUILD_OUTPUT: u32 = 3072;

/// Asks the fast model what `prepared` asks, its answer at most `output`
/// tokens: its answer as it came, or none (nothing to ask, or no answer
/// after [`ASKED`] calls).
pub(super) async fn ask(
    user_id: i32,
    operation: &'static str,
    schema_name: &str,
    output: u32,
    prepared: &StepPrepared,
) -> Option<String> {
    if prepared.skip {
        return None;
    }
    // In a memory bench question, what a failed ask failed of, kept until an
    // answer makes up for it: one dropped connection, waited out, does not
    // cost the question.
    #[cfg(test)]
    let mut before = Vec::new();
    for asked in 1..=ASKED {
        if asked > 1 {
            let long = wait_before(asked - 1);
            #[cfg(not(test))]
            wait(Wait { long }).await;
            // Not at all in a test build, outside a memory bench question,
            // whose network is real, or where a test says so.
            #[cfg(test)]
            if crate::services::ai_cost_ledger::spent::counting() || keeping::waits(long) {
                wait(Wait { long }).await;
            }
        }
        let answer = keeping::ask(Ask {
            how: super::super::call::Ask::new(super::super::call::Voice::Judge, user_id, operation)
                .cached(super::super::call::STANDING_CACHE)
                .output_at_most(output),
            system: &prepared.system,
            input: &prepared.input,
            schema_name,
            schema: &prepared.schema,
        });
        #[cfg(not(test))]
        let answer = answer.await;
        #[cfg(test)]
        let answer = {
            use crate::services::ai_cost_ledger::spent;
            let (answer, failed) = spent::failures_in(answer).await;
            match answer {
                Ok(_) => {
                    spent::made_up_for(std::mem::take(&mut before));
                    spent::said(failed);
                }
                Err(_) => before.extend(failed),
            }
            answer
        };
        match answer {
            Ok(answer) => return Some(answer),
            // What failed, not what was asked: no words of theirs.
            Err(_) if asked < ASKED => {
                let total = counted(&ASKED_AGAIN);
                keeping::tell(Told::AskedAgain { operation, asked });
                tracing::info!(
                    operation,
                    asked,
                    total,
                    "[memory-nodes] how things stand: asked again"
                );
            }
            Err(_) => {
                let total = counted(&UNANSWERED);
                keeping::tell(Told::Unanswered { operation, asked });
                tracing::warn!(
                    operation,
                    asked,
                    total,
                    "[memory-nodes] how things stand: no answer, not written"
                );
            }
        }
    }
    #[cfg(test)]
    crate::services::ai_cost_ledger::spent::said(before);
    None
}

/// Writes `read`'s rows, a node at a time: a node that cannot take its rows
/// leaves the others. A node's first building (`building`) is left out on
/// a node one of hers stands on by the time it is written: a stretch and
/// [`build_waiting`], when it is called, may build the same node at once.
/// How many were written.
pub(super) async fn write_rows(
    db: &DatabaseConnection,
    owner: i32,
    audience: &str,
    rows: Vec<RowOut>,
    building: bool,
    pen: &Thought,
) -> usize {
    let mut by_node: Vec<(String, Vec<RowIn>)> = Vec::new();
    for row in rows {
        let row = RowIn {
            id: row.id,
            node: row.node,
            kind: row.kind,
            body: row.body,
            author: Author::Her,
        };
        match by_node.iter_mut().find(|(at, _)| *at == row.node) {
            Some((_, rows)) => rows.push(row),
            None => by_node.push((row.node.clone(), vec![row])),
        }
    }
    let mut written = 0;
    for (node, rows) in by_node {
        let beside = write::Beside {
            unless_built: building,
            ..Default::default()
        };
        let write = WriteNodes {
            user_id: owner,
            audience,
            rows: &rows,
            pen,
            beside: &beside,
        };
        match want(db, write).await {
            // Left out whole: one of hers stood there by then.
            Ok(done) if building && done.rows.is_empty() => {}
            Ok(_) => written += rows.len(),
            Err(error) => {
                let total = counted(&NOT_WRITTEN);
                keeping::tell(Told::NotWritten { node: node.clone() });
                tracing::warn!(%error, node, total, "[memory-nodes] how things stand not written")
            }
        }
    }
    written
}

/// How things stand on each of her nodes of `audience` (`owner`'s) that
/// holds none of hers yet, from what she knows there: a topic's, and
/// theirs (「关于你」). One call to the fast model per node with something
/// on it; `leave_out` are memories not to go by (what a stretch just kept,
/// which the step after then reads as new). How many rows were written.
pub(crate) async fn build(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    audience: &str,
    leave_out: &[String],
    pen: &Thought,
) -> Result<usize, Error> {
    let built = Box::pin(build_on(
        db, user_id, owner, audience, leave_out, None, None, None, pen,
    ))
    .await?;
    Ok(built.written)
}

/// Each topic or person of `user_id`'s `audience` (their own) that holds
/// nothing of hers yet and has something new on it since it was last built
/// to nothing (`super::unbuilt`), built as upkeep built them, at most
/// `at_most` calls when given. How many calls were made.
///
/// Called by nothing since 12-07: the site owner stopped upkeep building
/// these until what it wrote has been looked over (a one-off thing could
/// come out as how things stand). Kept, with what `super::unbuilt` keeps
/// for it, so it can be called from upkeep again if that look says so.
#[allow(dead_code)]
pub(crate) async fn build_waiting(
    db: &DatabaseConnection,
    user_id: i32,
    audience: &str,
    at_most: Option<usize>,
    pen: &Thought,
) -> Result<usize, Error> {
    let waiting = super::unbuilt::waiting(db, user_id, audience).await?;
    if waiting.is_empty() {
        return Ok(0);
    }
    let built = Box::pin(build_on(
        db,
        user_id,
        user_id,
        audience,
        &[],
        Some(&waiting),
        at_most,
        Some(super::upkeep::DRIVER),
        pen,
    ))
    .await?;
    if built.written > 0 {
        tracing::info!(
            asked = built.asked,
            written = built.written,
            "[memory-nodes] how things stand built at upkeep"
        );
    }
    Ok(built.asked)
}

/// What [`build_on`] did: rows written, and calls made.
struct BuiltOn {
    written: usize,
    asked: usize,
}

/// [`build`], on `only` those nodes when given, at most `at_most` calls
/// when given; under the driver `going`, when given, its watch hears it is
/// still going before every call (a long night of her upkeep).
#[allow(clippy::too_many_arguments)]
async fn build_on(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    audience: &str,
    leave_out: &[String],
    only: Option<&[String]>,
    at_most: Option<usize>,
    going: Option<&'static str>,
    pen: &Thought,
) -> Result<BuiltOn, Error> {
    let mut built = BuiltOn {
        written: 0,
        asked: 0,
    };
    let heads = Heads {
        user_id: owner,
        audience,
    };
    for head in want(db, heads).await? {
        if !matches!(head.kind.as_deref(), Some("topic") | Some("person"))
            || only.is_some_and(|only| !only.contains(&head.node_id))
        {
            continue;
        }
        if at_most.is_some_and(|at_most| built.asked >= at_most) {
            break;
        }
        let node = FoldedNode {
            user_id: owner,
            audience,
            node: &head.node_id,
        };
        let Some(folded) = want(db, node).await? else {
            continue;
        };
        // Which entries it holds as read: kept if it is built to nothing,
        // so it is not asked again until they change.
        let seen = super::unbuilt::seen(&folded);
        let built_empty = || BuiltEmpty {
            user_id: owner,
            audience,
            node: &head.node_id,
            seen: &seen,
        };
        let ids: Vec<String> = read::entries_of(&folded)
            .into_iter()
            .flat_map(|entry| entry.memories)
            .collect();
        let still = StillHeld {
            memories: ids.clone(),
        };
        let held: Vec<String> = want(db, still)
            .await?
            .into_iter()
            .filter(|id| !leave_out.contains(id))
            .collect();
        let learned: BTreeMap<String, String> = want(db, LearnedOn { memories: ids })
            .await?
            .into_iter()
            .filter_map(|(id, at)| Some((id, day_of(at)?)))
            .collect();
        let input = BuildInput {
            node: NodeIn {
                id: head.node_id.clone(),
                name: head.name.clone(),
                kind: head.kind.clone(),
                folded,
            },
            held,
            learned,
        };
        let prepared = stands::build_prepare(input.clone())?;
        if prepared.skip {
            // Nothing to go by (nothing on it held): not read again by
            // `build_waiting` until something on it changes. Not when a stretch left
            // its facts out: the step after reads those.
            if leave_out.is_empty() {
                want(db, built_empty()).await;
            }
            continue;
        }
        built.asked += 1;
        if let Some(driver) = going {
            crate::services::agent::alive::still_going(driver);
        }
        let Some(output) = ask(
            user_id,
            "memory_standing_build",
            "standing_build",
            BUILD_OUTPUT,
            &prepared,
        )
        .await
        else {
            keeping::tell(Told::NoAnswer { building: true });
            tracing::info!("[memory-nodes] how things stand on a node not built: no answer");
            continue;
        };
        let read = stands::build_read(BuildReadInput {
            output,
            sync: want(db, SyncNow { owner }).await,
            node: input.node,
            held: input.held,
            learned: input.learned,
        })?;
        if read.unreadable {
            let total = counted(&UNREADABLE);
            keeping::tell(Told::Unreadable { building: true });
            tracing::info!(
                total,
                "[memory-nodes] how things stand on a node not built: the answer read as nothing"
            );
            // As one built to nothing: the same again is not asked hour
            // after hour.
            want(db, built_empty()).await;
            continue;
        }
        // Items of the answer the core left out: how many, and why; never
        // the words.
        if !read.dropped.is_empty() {
            keeping::tell(Told::ItemsLeftOut {
                node: head.node_id.clone(),
                kept: read.rows.len(),
                dropped: read.dropped.clone(),
            });
            tracing::info!(
                node = %head.node_id,
                kept = read.rows.len(),
                dropped = ?read.dropped,
                "[memory-nodes] how things stand on a node: items left out"
            );
        }
        if read.rows.is_empty() {
            want(db, built_empty()).await;
            continue;
        }
        let started = read.rows.clone();
        built.written += write_rows(db, owner, audience, read.rows, true, pen).await;
        want(
            db,
            StandingStarted {
                user_id: owner,
                audience,
                rows: &started,
            },
        )
        .await;
    }
    Ok(built)
}

pub(super) fn log_left(memory: Option<&str>, left: &[Left]) {
    if !left.is_empty() {
        keeping::tell(Told::LeftAsItIs {
            memory: memory.map(str::to_string),
            left: left.to_vec(),
        });
    }
    for one in left {
        tracing::info!(
            memory = memory.unwrap_or("batch"),
            item = %one.item,
            item_whose = %one.item_whose,
            fact_whose = %one.fact_whose,
            "[memory-nodes] how another person's life stands left as it is"
        );
    }
}

/// How the facts a stretch of `user_id`'s private talk kept affect how
/// their life stands, written on the nodes of `audience` (`owner`'s):
/// a single fact asks per-fact, and multiple facts ask in one stretch batch
/// (including unplaced `Placement::Nowhere` facts). `replaced` are the
/// facts that took the place of something she knew. How many rows were written.
pub(crate) async fn after_settled(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &Audience,
    audience: &str,
    facts: &[Fact],
    replaced: &[String],
    pen: &Thought,
) -> Result<usize, Error> {
    if let Some(another_way) =
        super::stepped::after_settled(db, user_id, owner, present, audience, facts, replaced, pen)
    {
        return another_way.await;
    }
    let mut written = 0;
    // What rests on a memory they took back goes before anything is read
    // here: forgetting never reached it if it was taken back on another of
    // her ends, or before forgetting reached 「现在」.
    want(
        db,
        TakenBackHere {
            user_id: owner,
            audience,
        },
    )
    .await?;
    if facts.is_empty() {
        return Ok(0);
    }
    // A node a fact is put on that none of hers ever stood on (what she
    // kept there before 「现在」 was written): first how things stood there
    // before this stretch, so what it changes is changed, not only started.
    let mut touched: Vec<String> = Vec::new();
    for fact in facts {
        let placement = PlacementOf {
            memory: &fact.memory,
        };
        if let Some(node) = want(db, placement)
            .await?
            .and_then(|placement| placement.node_id)
            && !touched.contains(&node)
        {
            touched.push(node);
        }
    }
    let standing = StandingOn {
        user_id: owner,
        audience,
        nodes: &touched,
    };
    let due = stands::build_due(&BuildDueInput {
        nodes: want(db, standing).await?,
    });
    if due.due {
        let kept: Vec<String> = facts.iter().map(|fact| fact.memory.clone()).collect();
        // Boxed, as is `ask` below: in the debug build the site runs, this
        // frame would otherwise hold room for each of them on the stack.
        written += Box::pin(build_on(
            db,
            user_id,
            owner,
            audience,
            &kept,
            Some(&due.nodes),
            None,
            None,
            pen,
        ))
        .await?
        .written;
    }
    let heads = Heads {
        user_id: owner,
        audience,
    };
    let heads: HashMap<String, read::Head> = want(db, heads)
        .await?
        .into_iter()
        .map(|head| (head.node_id.clone(), head))
        .collect();
    if let [fact] = facts {
        written +=
            step_single(db, user_id, owner, present, audience, facts, fact, replaced, &heads, pen)
                .await?;
    } else {
        written += super::standing_batch::step_batch(
            db, user_id, owner, present, audience, facts, replaced, &heads, pen,
        )
        .await?;
    }
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
async fn step_single(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &Audience,
    audience: &str,
    facts: &[Fact],
    fact: &Fact,
    replaced: &[String],
    heads: &HashMap<String, read::Head>,
    pen: &Thought,
) -> Result<usize, Error> {
    let step = step_of(db, user_id, owner, present, audience, facts, fact, replaced, heads).await?;
    let prepared = stands::step_prepare(step.clone())?;
    let Some(output) = Box::pin(ask(
        user_id,
        "memory_standing_step",
        "standing_step",
        STEP_OUTPUT,
        &prepared,
    ))
    .await
    else {
        if !prepared.skip {
            keeping::tell(Told::NoAnswer { building: false });
            tracing::info!("[memory-nodes] how things stand not asked: no answer");
        }
        return Ok(0);
    };
    let read = stands::step_read(StepReadInput {
        output,
        sync: want(db, SyncNow { owner }).await,
        fact: step.fact,
        known: step.known,
        nodes: step.nodes,
        people: step.people,
    })?;
    if read.unreadable {
        let total = counted(&UNREADABLE);
        keeping::tell(Told::Unreadable { building: false });
        tracing::info!(
            total,
            "[memory-nodes] how things stand not written: the answer read as nothing"
        );
        return Ok(0);
    }
    log_left(Some(&fact.memory), &read.left);
    let still = read.still_so;
    let written = write_rows(db, owner, audience, read.rows, false, pen).await;
    want(
        db,
        StandingSeen {
            user_id: owner,
            audience,
            fact: &fact.memory,
            still: &still,
        },
    )
    .await;
    Ok(written)
}

/// What the core is given of one fact: the fact, what it brings to mind
/// (read quietly, not her remembering; not what this stretch kept), and
/// the nodes either is kept on, folded.
#[allow(clippy::too_many_arguments)]
async fn step_of(
    db: &DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &Audience,
    audience: &str,
    facts: &[Fact],
    fact: &Fact,
    replaced: &[String],
    heads: &HashMap<String, read::Head>,
) -> Result<StepInput, Error> {
    let own = standing_batch::placement_on(db, &fact.memory).await?;
    let known: Vec<KnownIn> =
        standing_batch::recall_candidates(db, user_id, present, facts, fact)
            .await?
            .into_iter()
            .take(stands::KNOWN)
            .map(|(_, item)| item)
            .collect();
    let ids = own.iter().chain(known.iter().flat_map(|k| k.on.iter()));
    let nodes = standing_batch::collect_nodes(db, owner, audience, ids, heads).await?;
    let learned = LearnedOn {
        memories: vec![fact.memory.clone()],
    };
    let learned = want(db, learned)
        .await?
        .get(&fact.memory)
        .and_then(|at| day_of(*at));
    Ok(StepInput {
        fact: FactIn {
            memory: fact.memory.clone(),
            text: fact.text.clone(),
            happened: fact
                .standing
                .happened
                .as_ref()
                .map(|happened| happened.from.clone()),
            learned,
            replaced: replaced.contains(&fact.memory),
            on: own,
        },
        known,
        nodes,
        people: standing_batch::people_for(present, heads),
    })
}

#[cfg(test)]
mod tests {
    use super::super::stepped::tallied;
    use super::*;

    fn prepared() -> StepPrepared {
        StepPrepared {
            skip: false,
            system: "how things stand".into(),
            schema: serde_json::json!({"type": "object"}),
            input: "{}".into(),
        }
    }

    /// The model, as the scene answers it: `answers` in turn, `None` a
    /// call that failed.
    fn answering(answers: Vec<Option<&str>>) {
        let mut world = crate::services::channel_group::g0::World::new(0.0);
        world.models.insert(
            "memory_standing_step".into(),
            answers
                .into_iter()
                .map(|answer| answer.map(str::to_string))
                .collect(),
        );
        crate::services::channel_group::g0::enter(world);
    }

    /// A call that fails is asked again, and every one counted: two asks
    /// again and then none answered is one lost, for the status to show.
    #[tokio::test]
    async fn a_call_that_keeps_failing_is_asked_again_and_counted() {
        answering(vec![None, None, None]);
        let before = failures();
        let (answer, counts) = tallied(ask(
            7,
            "memory_standing_step",
            "standing_step",
            STEP_OUTPUT,
            &prepared(),
        ))
        .await;
        crate::services::channel_group::g0::leave();
        assert_eq!(answer, None);
        assert_eq!(counts, [2, 1, 0, 0]);
        // The site's own, which other tests may add to meanwhile.
        let now = failures();
        assert!(now.asked_again >= before.asked_again + 2);
        assert!(now.unanswered > before.unanswered);
    }

    #[tokio::test]
    async fn a_call_answered_the_second_time_is_not_lost() {
        answering(vec![None, Some("{\"items\":[]}")]);
        let (answer, counts) = tallied(ask(
            7,
            "memory_standing_step",
            "standing_step",
            STEP_OUTPUT,
            &prepared(),
        ))
        .await;
        crate::services::channel_group::g0::leave();
        assert_eq!(answer.as_deref(), Some("{\"items\":[]}"));
        assert_eq!(counts, [1, 0, 0, 0]);
    }

    /// In a memory bench question an ask again waits as a memory job does,
    /// 5 s and then 30 s, and an answer that comes leaves the run unfailed.
    #[tokio::test(start_paused = true)]
    async fn in_a_bench_question_an_ask_again_waits_as_a_memory_job_does() {
        answering(vec![None, None, Some("{\"items\":[]}")]);
        let started = tokio::time::Instant::now();
        let (answer, failed) = crate::services::ai_cost_ledger::spent::failures_in(ask(
            7,
            "memory_standing_step",
            "standing_step",
            STEP_OUTPUT,
            &prepared(),
        ))
        .await;
        crate::services::channel_group::g0::leave();
        assert_eq!(answer.as_deref(), Some("{\"items\":[]}"));
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(35));
        assert!(failed.is_empty(), "{failed:?}");
    }
}
