//! Going over a private talk from what was said (`myriad_merope::settle_raw`):
//! no short note is taken line by line there; the talk itself is what she
//! has of it for now, and going over keeps for good what lasts, straight
//! from their lines, with what she said worth keeping having said.
//!
//! The job's `from` is where the lines not yet gone over begin, and it keeps
//! the lines gone over lately ([`Read`]): a line said a moment before the
//! last one gone over but written after it was read is gone over with the
//! next stretch, never passed by, and a line already gone over is shown
//! only as what came before (context), never gone over twice. Both move on
//! only with what going over keeps, in the transaction that writes it
//! (`store::memory_jobs::finish`).

use myriad_memory::keep;
use myriad_merope::settle_raw::{self as raw, Who};

use super::super::keeping::{
    self, Clock, Lane, Place, SaidOfHerself, SiteOwner, StartDeadline, TimeLeft, Zone, at_once,
    in_lane, want,
};
use super::super::memory_jobs::{Effect, Failure};
#[cfg(test)]
use super::ChatMemoryUpdate;
use super::{ChatMemoryUpdates, Rests};

mod again;
mod known;
mod lines;
pub(in crate::services::agent::merope) mod stepped;
pub(in crate::services::agent::merope) use again::DropCounts;
pub(in crate::services::agent::merope) use lines::{ELSEWHERE, Read, SAID, Spoken, words_of};
pub(in crate::services::agent::merope) use known::{Known, what_she_knows};
use lines::{Lines, lines, read_of};
pub(super) use lines::{of_a_game, their_message};

/// What she already said of herself shown beside it, at most.
const YOURS: usize = 5;
/// Of the time a stretch has, what is left for after the last answer:
/// what it gives checked against what she was not shown, and the rest.
const KEPT_FOR_AFTER: std::time::Duration = std::time::Duration::from_secs(20);
/// Of that, up to this long is for the check.
const CHECKED_AFTER: std::time::Duration = std::time::Duration::from_secs(15);
/// Asked again about lines accounted for nowhere only with this long left.
const ASKED_AGAIN_WITHIN: std::time::Duration = std::time::Duration::from_secs(15);
/// Output a pass may take, thinking included: as much as a keeping call
/// has (`call::keeping`), whichever way it is asked to think.
const OUTPUT: u32 = 16_000;

/// How going over is asked to think: as she keeps what was said
/// (`call::Voice::Keeping`). The memory bench can ask it to think little
/// (`MEROPE_MEMORY_BENCH_SETTLE_THINKING=low`, test builds only), to see
/// what that costs in what is kept.
fn voice() -> super::super::call::Voice {
    #[cfg(test)]
    if std::env::var("MEROPE_MEMORY_BENCH_SETTLE_THINKING").as_deref() == Ok("low") {
        return super::super::call::Voice::Hers;
    }
    super::super::call::Voice::Keeping
}

/// An answer read as production reads it (`parse_raw_settle`). The memory
/// bench can read it without the evidence gate, to see what the gate buys
/// (`MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE=1`, test builds only: the core's
/// reading without it is there only with `test-ablation`, which only the
/// site's tests turn on).
fn parse(
    answer: &str,
    lines: &[raw::Line],
    known: &[String],
    asked: &[String],
    offered: usize,
    only: Option<&[usize]>,
) -> Option<raw::RawSettled> {
    #[cfg(test)]
    if super::super::memory_bench::without_evidence_gate() {
        return raw::parse_raw_settle_without_evidence_gate(
            answer, lines, known, asked, offered, only,
        );
    }
    raw::parse_raw_settle(answer, lines, known, asked, offered, only)
}

/// What going over one pass gives: what to keep, and how many of their
/// lines were still accounted for nowhere after asking again about them
/// (none is lost: the line itself stays).
#[derive(Debug, Default)]
pub(in crate::services::agent::merope) struct Gone {
    pub updates: ChatMemoryUpdates,
    /// For each of `updates.updates`, the indexes in the pass's lines it
    /// comes from (a taking back: the line taking it back).
    pub from: Vec<Vec<usize>>,
    pub asked_again: usize,
    pub left: usize,
    /// Their messages (`agent_messages.id`) they took back in the stretch
    /// itself, never kept of it, and those asking her not to keep something.
    pub let_go: Vec<i32>,
    pub dropped: DropCounts,
}

static LEFT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ASKED_AGAIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Lines of theirs gone over and still accounted for nowhere since the site
/// started, and how many were asked about again: counts, never words.
pub(crate) fn unaccounted() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (LEFT.load(Relaxed), ASKED_AGAIN.load(Relaxed))
}

/// Of `stretch` (oldest first), the lines up to `last`'s and what she said
/// after it, until their next line not gone over: what came after is the
/// next stretch's. A line too short to be one of a stretch ('对') begins
/// none: it is of this.
pub(in crate::services::agent::merope) fn up_to(
    stretch: Vec<Spoken>,
    last: chrono::DateTime<chrono::FixedOffset>,
) -> Vec<Spoken> {
    let said: Vec<raw::stretch::Said> = stretch
        .iter()
        .map(|line| raw::stretch::Said {
            at: line.at,
            theirs: line.theirs,
            gone: line.gone,
            enough: words_of(&line.text).is_some(),
        })
        .collect();
    let mut stretch = stretch;
    stretch.truncate(raw::stretch::up_to(&said, last));
    stretch
}

/// `lines` as the core tells which of them are gone over now
/// ([`raw::stretch`]), each of its message (`messages`, [`messages_of`]).
fn spoken<'a>(lines: &'a [Spoken], messages: &'a [String]) -> Vec<raw::stretch::Spoken<'a>> {
    lines
        .iter()
        .zip(messages)
        .map(|(line, message)| raw::stretch::Spoken {
            message,
            theirs: line.theirs,
            text: &line.text,
            at: line.at,
            gone: line.gone,
            passed: &line.passed,
        })
        .collect()
}

/// Of `stretch`, what this pass shows: from at most
/// [`raw::BEFORE_SHOWN`] lines gone over before its first line not gone
/// over, up to where the pass ends.
pub(in crate::services::agent::merope) fn this_pass(stretch: &[Spoken]) -> std::ops::Range<usize> {
    raw::stretch::this_pass(&spoken(stretch, &messages_of(stretch)))
}

/// When a line was said, as she is shown it.
fn said_at(at: chrono::DateTime<chrono::FixedOffset>) -> String {
    at.with_timezone(&at_once(Zone))
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

fn as_shown<'a>(
    line: &'a Spoken,
    at: Option<&'a str>,
    message: Option<&'a str>,
    text: &'a str,
    passed: bool,
) -> raw::Line<'a> {
    raw::Line {
        who: match (line.theirs, passed) {
            (false, _) => Who::You,
            (true, false) => Who::Them,
            (true, true) => Who::Passed,
        },
        text,
        in_game: line.in_game,
        before: line.gone,
        at,
        message,
    }
}

/// Of each of `lines`, its message (`agent_messages.id`) as the core is
/// told it: a quote runs on from one part into the next only within one
/// message, never across two said in the same minute.
fn messages_of(lines: &[Spoken]) -> Vec<String> {
    lines.iter().map(|line| line.id.to_string()).collect()
}

/// `lines` as a pass is shown them, a long one part by part
/// ([`raw::line_parts`]), and what they passed on in one apart from their
/// own words beside it ([`raw::passed_parts`], `Who::Passed`): the parts,
/// and of each its line's index. Each part is accounted for, and is of its
/// line's message (`messages`, [`messages_of`]).
fn in_parts<'a>(
    lines: &'a [Spoken],
    at: &'a [Option<String>],
    messages: &'a [String],
) -> (Vec<raw::Line<'a>>, Vec<usize>) {
    let mut parts = Vec::new();
    let mut of = Vec::new();
    for (index, ((line, at), message)) in lines.iter().zip(at).zip(messages).enumerate() {
        for (passed, said) in raw::passed_parts(&line.text, &line.passed) {
            if !line.passed.is_empty() && said.trim().is_empty() {
                continue;
            }
            for part in raw::line_parts(said) {
                parts.push(as_shown(line, at.as_deref(), Some(message), part, passed));
                of.push(index);
            }
        }
    }
    (parts, of)
}

/// `lines`, each part of a long one a line of its own of the same message,
/// so a pass may end within it; of the one gone over in part, the parts that
/// were are gone.
pub(in crate::services::agent::merope) fn by_part(
    lines: Vec<Spoken>,
    partway: Option<(i32, usize)>,
) -> Vec<Spoken> {
    let messages = messages_of(&lines);
    let partway = partway.map(|(id, done)| (id.to_string(), done));
    let partway = partway.as_ref().map(|(id, done)| (id.as_str(), *done));
    raw::stretch::by_part(&spoken(&lines, &messages), partway)
        .into_iter()
        .map(|part| Spoken {
            text: part.text.to_string(),
            gone: part.gone,
            passed: part.passed,
            ..lines[part.line].clone()
        })
        .collect()
}

/// `keep::saying`, by their messages.
#[cfg(test)]
fn saying(evidence: &str, lines: &[&Spoken]) -> Vec<i32> {
    let lines: Vec<Spoken> = lines.iter().map(|line| (*line).clone()).collect();
    let (ids, all) = (messages_of(&lines), (0..lines.len()).collect::<Vec<_>>());
    let saying = keep::saying(evidence, &spoken(&lines, &ids), &all);
    saying.into_iter().map(|index| lines[index].id).collect()
}

/// `keep::whole`, by their messages.
#[cfg(test)]
fn whole(lines: &[Spoken], parts: &[raw::Line], of: &[usize], let_go: &[usize]) -> Vec<i32> {
    let whole = keep::whole(&spoken(lines, &messages_of(lines)), parts, of, let_go);
    whole.into_iter().map(|index| lines[index].id).collect()
}

/// What a pass of `lines` gives (`keep::given`), its lines told by their
/// messages: what to keep, of each update the lines it comes from, and
/// their messages let go of.
fn by_message(
    given: keep::Given,
    lines: &[Spoken],
) -> (ChatMemoryUpdates, Vec<Vec<usize>>, Vec<i32>) {
    let id = |index: &usize| lines[*index].id;
    let from = given.updates.iter().map(|one| one.from.clone()).collect();
    let taken_back_in = (given.updates.iter().enumerate())
        .filter_map(|(place, one)| Some((place, id(&one.taken_back_in?))))
        .collect();
    let said_from = (given.rests.into_iter())
        .map(|(evidence, rests)| {
            let lines = rests.lines.iter().map(id).collect();
            let first = rests.first;
            (evidence, Rests { first, lines })
        })
        .collect();
    let updates = ChatMemoryUpdates {
        updates: given.updates.into_iter().map(Into::into).collect(),
        said: given.said,
        put_onto: given.put_onto,
        taken_back_in,
        said_from,
        ..ChatMemoryUpdates::default()
    };
    (updates, from, given.let_go.iter().map(id).collect())
}

/// A private talk's stretch, gone over (`memory_jobs::Payload::Settle`):
/// its lines from `from` (and any written late since those `read`), up to
/// `last`'s and her answer, placed on her nodes and gone over, a pass at a
/// time. What this pass read comes back with what it keeps.
pub(in crate::services::agent::merope) async fn settle_raw(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    from: chrono::DateTime<chrono::FixedOffset>,
    last: chrono::DateTime<chrono::FixedOffset>,
    read: Option<&Read>,
) -> Result<Effect, Failure> {
    if let Some(another_way) = stepped::gone_over(db, user_id, present, from, last, read) {
        return another_way.await;
    }
    in_lane(
        Lane::Pass,
        next_pass(db, user_id, present, from, last, read),
    )
    .await
}

/// [`settle_raw`], on its lane.
async fn next_pass(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    from: chrono::DateTime<chrono::FixedOffset>,
    last: chrono::DateTime<chrono::FixedOffset>,
    read: Option<&Read>,
) -> Result<Effect, Failure> {
    // What is asked after the first answer has what is left of the time.
    let until = at_once(StartDeadline {
        after: super::super::memory_jobs::SETTLE_LIMIT - KEPT_FOR_AFTER,
    });
    let looks_from = Read::looks_from(read, from);
    let mut stretch = lines(db, user_id, present, looks_from, Lines::Before).await?;
    for line in &mut stretch {
        line.gone = true;
    }
    // Those read already do not crowd out the ones that were not.
    let at_most = raw::stretch::reads(read.map_or(0, |read| read.lines.len())) as i64;
    let found = lines(db, user_id, present, looks_from, Lines::From(at_most)).await?;
    let more = found.len() as i64 >= at_most;
    let found_to = found.last().map(|line| line.at);
    for mut line in found {
        line.gone |= read.is_some_and(|read| read.has(line.id));
        stretch.push(line);
    }
    let here = stretch.len();
    let mut stretch = up_to(stretch, last);
    // As many as are read at once, and the stretch does not end among them:
    // the rest of it is gone over next.
    let next = raw::stretch::more_after(more, stretch.len() < here, found_to);
    if !stretch.iter().any(|line| line.theirs && !line.gone) {
        return Ok(match next {
            Some(_) => Effect::SettledFromLines {
                updates: ChatMemoryUpdates::default(),
                settled: Vec::new(),
                rest: next,
                read: read_of(&stretch),
                partway: None,
                let_go: Vec::new(),
            },
            None => Effect::NoChange,
        });
    }
    let was_partway = read.and_then(|read| read.partway);
    stretch = by_part(stretch, was_partway);
    let pass = this_pass(&stretch);
    let ids = messages_of(&stretch);
    let left = raw::stretch::left_after(&spoken(&stretch, &ids), pass.end, next);
    let rest = left.rest;
    // Ending within a long message: its parts up to there are gone over.
    let partway = left
        .partway
        .map(|(_, parts)| (stretch[pass.end - 1].id, parts));
    let this = &stretch[pass];
    let site_owner = want(db, SiteOwner).await.ok().flatten();
    use super::super::memory_nodes::placing::Line;
    let placed = want(
        db,
        Place {
            user_id,
            site_owner,
            lines: &messages(this, &stretch, was_partway.map(|(id, _)| id))
                .into_iter()
                .map(|(line, text)| Line {
                    id: line.id,
                    theirs: line.theirs,
                    text,
                    at: line.at,
                })
                .collect::<Vec<_>>(),
        },
    )
    .await;
    let today = at_once(Clock)
        .with_timezone(&at_once(Zone))
        .format("%Y-%m-%d (%A)")
        .to_string();
    let gone = go_over(
        db,
        user_id,
        present,
        this,
        &today,
        site_owner,
        &placed,
        Some(until),
    )
    .await?;
    stepped::told(&gone);
    let mut read = read_of(this);
    read.retain(|(_, id)| partway.is_none_or(|(partway, _)| *id != partway));
    let updates = gone.updates;
    // Of a message another pass goes over the rest of, only a part is told.
    let mut let_go = gone.let_go;
    let_go.retain(|id| {
        ![partway, was_partway]
            .into_iter()
            .flatten()
            .any(|(partway, _)| partway == *id)
    });
    Ok(Effect::SettledFromLines {
        settled: vec![Vec::new(); updates.updates.len()],
        updates,
        rest,
        read,
        partway,
        let_go,
    })
}

/// The messages this pass begins to go over, each with the whole of what it
/// says in `stretch`: what is gone over now or was before in a pass that
/// ended within it (`begun`) is not given again. Of theirs, only their own
/// words: one all of which they passed on is not given.
fn messages<'a>(
    this: &'a [Spoken],
    stretch: &[Spoken],
    begun: Option<i32>,
) -> Vec<(&'a Spoken, String)> {
    let mut messages: Vec<(&Spoken, String)> = Vec::new();
    for line in this.iter().filter(|line| !line.gone) {
        if Some(line.id) == begun || messages.iter().any(|(one, _)| one.id == line.id) {
            continue;
        }
        let of: Vec<&Spoken> = stretch.iter().filter(|part| part.id == line.id).collect();
        let whole: String = if of.iter().all(|part| part.passed.is_empty()) {
            of.iter().map(|part| part.text.as_str()).collect()
        } else {
            let own: Vec<String> = of.iter().map(|part| part.own_words()).collect();
            own.into_iter().filter(|own| !own.is_empty()).collect::<Vec<_>>().join("\n")
        };
        if whole.is_empty() && of.iter().any(|part| !part.passed.is_empty()) {
            continue;
        }
        messages.push((line, whole));
    }
    messages
}

/// One pass gone over: `lines` (those `gone` shown as context only, each
/// with when it was said), what she knows of them (the newest, and what
/// each of their lines brings to mind), what they asked her not to keep, the topics on her nodes it most
/// likely touches (`placed` it there first) and what she already said of
/// herself.
/// Their lines it accounts for nowhere are asked about once more, alone,
/// in the time left before `until`.
/// The bench goes over its sessions with this too.
#[allow(clippy::too_many_arguments)]
pub(in crate::services::agent::merope) async fn go_over(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    lines: &[Spoken],
    today: &str,
    site_owner: Option<i32>,
    placed: &[String],
    until: Option<std::time::Instant>,
) -> Result<Gone, Failure> {
    let Known {
        known,
        asked,
        pending,
    } = what_she_knows(db, user_id, present, lines).await?;
    let new = || lines.iter().filter(|line| !line.gone);
    let at: Vec<Option<String>> = lines.iter().map(|line| Some(said_at(line.at))).collect();
    let ids = messages_of(lines);
    let (shown_lines, of) = in_parts(lines, &at, &ids);
    // Their own words: what they passed on is no topic of theirs.
    let theirs = new()
        .filter(|line| line.theirs)
        .map(Spoken::own_words)
        .collect::<Vec<_>>()
        .join("\n");
    if theirs.trim().is_empty() {
        return Ok(Gone::default());
    }
    let offered = if present.is_group() {
        Vec::new()
    } else {
        super::super::memory_nodes::facts::shown_topics(db, user_id, site_owner, &theirs, placed)
            .await
    };
    let talk = new()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let yours: Vec<String> = want(
        db,
        SaidOfHerself {
            present,
            talk: &talk,
            at_most: YOURS,
        },
    )
    .await
    .into_iter()
    .map(|said| said.said)
    .collect();
    let topics = super::settle::shown_topics(&offered);
    let examples = myriad_merope::chat_remember::Examples::for_words(&theirs);
    let system = raw::raw_settle_system_prompt(&known, &asked, examples);
    let ask = |only: Option<Vec<usize>>,
               within: std::time::Duration,
               system: &str,
               asked: &[String]| {
        let input = raw::raw_settle_input(&shown_lines, today, &topics, &yours, only.as_deref());
        let (system, asked) = (system.to_string(), asked.to_vec());
        let (shown_lines, known, pending) = (&shown_lines, &known, &pending);
        let offered = offered.len();
        async move {
            let answer = keeping::ask(keeping::Ask {
                how: super::super::call::Ask::new(voice(), user_id, "chat_settle")
                    .cached(super::super::call::SETTLE_CACHE)
                    .within(within)
                    .output_at_most(OUTPUT),
                system: &system,
                input: &input,
                schema_name: raw::RAW_SETTLE_SCHEMA_NAME,
                schema: &raw::raw_settle_schema(),
            })
            .await?;
            let read = |asked: &[String]| {
                let only = only.as_deref();
                parse(&answer, shown_lines, known, asked, offered, only)
            };
            let mut got =
                read(&asked).ok_or(Failure::Model(super::super::call::Failure::InvalidOutput))?;
            // Asked for over again while it waits for that second look: it
            // is held to, whatever they let her before (`held_to`).
            if !pending.is_empty() {
                let others: Vec<String> =
                    (asked.iter().filter(|one| !pending.contains(one)).cloned()).collect();
                let again = read(&others).map(|got| got.asked).unwrap_or_default();
                (got.asked).extend(again.into_iter().filter(|one| pending.contains(&one.fact)));
            }
            Ok::<_, Failure>(got)
        }
    };
    let time_left = |longest: std::time::Duration, after: std::time::Duration| {
        until.map_or(longest, |until| {
            at_once(TimeLeft {
                until: until + after,
            })
            .min(longest)
        })
    };
    let settle_within = || time_left(super::settle::SETTLE_TIMEOUT, std::time::Duration::ZERO);
    let got = ask(None, settle_within(), &system, &asked).await?;
    let check_within = || {
        time_left(
            super::super::memory_nodes::take_back_check::TIMEOUT,
            CHECKED_AFTER,
        )
    };
    let again_prompt = again::prompt_for_again(&known, &asked, &got.asked, examples);
    let mut asked_again = 0;
    let within = settle_within();
    let ask_again = async {
        if got.left.is_empty() || within < ASKED_AGAIN_WITHIN {
            return None;
        }
        asked_again = got.left.len();
        ASKED_AGAIN.fetch_add(asked_again as u64, std::sync::atomic::Ordering::Relaxed);
        let (again_asked, again_system) = again::prompt_parts(&again_prompt, &asked, &system);
        // Asked again only about those (with pass-1 `notToKeep` in view): what
        // it gives is added; failing, they stay accounted for nowhere, as they were.
        ask(Some(got.left.clone()), within, again_system, again_asked)
            .await
            .ok()
    };
    let (told, again) = tokio::join!(
        in_lane(
            Lane::Doubts,
            again::doubts(user_id, &got, &shown_lines, check_within())
        ),
        in_lane(Lane::Again, ask_again)
    );
    let check_until = until.map(|until| until + CHECKED_AFTER);
    let (got, mut dropped) =
        again::with_second_pass(user_id, got, again, &told, &shown_lines, check_until).await;
    if !got.left.is_empty() {
        LEFT.fetch_add(got.left.len() as u64, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(
            user_id,
            lines = got.left.len(),
            "[chat-remember] lines of theirs gone over and accounted for nowhere: they stay as said"
        );
    }
    let left = got.left.len();
    let mut given = keep::given(
        got,
        &spoken(lines, &ids),
        &shown_lines,
        &of,
        &super::settle::as_topics(&offered),
    );
    let not_to_keep = std::mem::take(&mut given.asked);
    let (mut updates, mut from, let_go) = by_message(given, lines);
    // What she has but was not shown: the same thing said another way is
    // not kept twice.
    let before = again::kept_facts(&updates);
    let within = time_left(super::already::TIMEOUT, CHECKED_AFTER);
    super::already::check_for_good(db, user_id, present, &known, &mut updates, within).await;
    dropped.finish(user_id, before, &updates, asked_again, left);
    // Checking may drop or merge facts: where each came from is kept only
    // while they still line up.
    if from.len() != updates.updates.len() {
        from = vec![Vec::new(); updates.updates.len()];
    }
    // What they asked her not to keep, each in the line asking it; after
    // what is checked, for each is known by its place.
    for one in not_to_keep {
        from.push(one.from.clone());
        updates.push_asked(one.into());
    }
    Ok(Gone {
        updates,
        from,
        asked_again,
        left,
        let_go,
        dropped,
    })
}

#[cfg(test)]
#[path = "settle_raw_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "settle_raw_db_tests.rs"]
mod db_tests;

#[cfg(test)]
#[path = "settle_golden_tests.rs"]
mod golden;
