//! A stretch of talk in the queue, by the shared core
//! (`myriad_memory::keep`): what becomes of it when it is taken up and when
//! it ends is the core's to say. Here are only the rows it is read from and
//! written to, on the transaction the caller holds the lock on.

use super::super::super::{call, chat_remember::ChatMemoryUpdates};
use super::*;
use crate::services::agent::memory::unified::Audience;
use myriad_memory::keep;

/// A model's failure, as the core names it.
pub(super) fn model(failure: call::Failure) -> keep::Model {
    use call::Failure as Site;
    match failure {
        Site::Unavailable => keep::Model::Unavailable,
        Site::Timeout => keep::Model::Timeout,
        Site::Transport => keep::Model::Transport,
        Site::Upstream => keep::Model::Upstream,
        Site::RateLimited => keep::Model::RateLimited,
        Site::Rejected => keep::Model::Rejected,
        Site::Refused => keep::Model::Refused,
        Site::InvalidOutput => keep::Model::InvalidOutput,
        Site::StreamInterrupted => keep::Model::StreamInterrupted,
        Site::Quota => keep::Model::Quota,
        Site::CutOff => keep::Model::CutOff,
        Site::Unknown => keep::Model::Unknown,
    }
}

pub(super) fn failed(failure: &Failure) -> keep::Failure {
    match failure {
        Failure::Model(why) => keep::Failure::Model(model(*why)),
        Failure::NotTold(why) => keep::Failure::NotTold(model(*why)),
        Failure::Unreached { last, shown } => keep::Failure::Unreached {
            last: model(*last),
            shown: model(*shown),
        },
        Failure::Storage => keep::Failure::Storage,
    }
}

/// The stretch `job` holds, as the core has it; none when it holds none.
fn queued(job: &Job) -> Option<keep::Queued> {
    let Some(Payload::Settle { from, .. }) = &job.data else {
        return None;
    };
    Some(keep::Queued {
        from: *from,
        said_from: job.said_from,
        attempts: job.attempts,
        outcome: job.outcome.clone(),
        ready: job.ready,
        untold: job.untold_so_far(),
        unread_from: job.unread_from,
        unread_times: job.unread_times,
        brought: job.brought.map(|brought| keep::Brought {
            since: brought.since,
            own: brought.own,
            times: brought.times,
        }),
    })
}

/// What they said while it was gone over.
fn next(job: &Job) -> Option<keep::Next> {
    let next = job.next.as_ref()?;
    let Payload::Settle { from, present, .. } = next else {
        return None;
    };
    Some(keep::Next {
        from: *from,
        waiting: next.waiting(),
        group: present.is_group(),
    })
}

/// [`queued`], written back.
fn put(job: &mut Job, queued: keep::Queued) {
    if let Some(Payload::Settle { from, .. }) = &mut job.data {
        *from = queued.from;
    }
    job.said_from = queued.said_from;
    job.attempts = queued.attempts;
    job.outcome = queued.outcome;
    job.ready = queued.ready;
    job.put_untold(queued.untold);
    job.unread_from = queued.unread_from;
    job.unread_times = queued.unread_times;
    job.brought = queued.brought.map(|brought| settling::Brought {
        since: brought.since,
        own: brought.own,
        times: brought.times,
    });
}

/// `job` as the core says it is `done` with, its claim let go of.
/// `gave_back`: what it gives back, when it gives any, was kept.
fn set_down(job: &mut Job, done: keep::Done, gave_back: bool) {
    let mut queued = done.queued;
    if let Some(given) = done.give_back
        && !gave_back
    {
        queued = given.otherwise;
    }
    match done.holds {
        keep::Holds::Same => {
            if let (Some(data), Some(next)) = (&mut job.data, job.next.take()) {
                data.fold(next);
            }
        }
        keep::Holds::Next | keep::Holds::Nothing => job.data = job.next.take(),
    }
    put(job, queued);
    job.token = None;
    job.lease = 0;
}

/// [`set_down`], counted, what it gives back kept first, on `tx`. What was,
/// to be put on her nodes.
async fn end(
    tx: &sea_orm::DatabaseTransaction,
    job: &mut Job,
    done: keep::Done,
) -> anyhow::Result<Option<settling::Kept>> {
    settling::count(&done.counts);
    let mut gave_back = None;
    if done.counts.left_unread {
        let given = done.give_back.as_ref().map(|one| (one.since, one.until));
        gave_back = settling::leave_unread(tx, job, given).await?;
    }
    set_down(job, done, gave_back.is_some());
    Ok(gave_back)
}

/// The stretch `job` holds is due. Whether it is gone over now; else its
/// tries were spent and it is done with, what it gave back among `kept`.
pub(super) async fn take_up(
    tx: &sea_orm::DatabaseTransaction,
    job: &mut Job,
    now: i64,
    kept: &mut Vec<settling::Kept>,
) -> anyhow::Result<bool> {
    let Some(waiting) = queued(job) else {
        anyhow::bail!("wrong memory job kind");
    };
    let next = next(job);
    let mut holds = None;
    loop {
        match keep::take_up(&waiting, next.as_ref(), now, holds) {
            keep::TakenUp::AskHolds => holds = Some(current(tx, job, true).await?),
            keep::TakenUp::Taken(taken) => {
                put(job, taken);
                return Ok(true);
            }
            keep::TakenUp::Spent(done) => {
                let was = job.clone();
                let judge = done.judge;
                kept.extend(end(tx, job, *done).await?);
                if judge {
                    judge_lines(tx, &was).await?;
                }
                return Ok(false);
            }
        }
    }
}

/// What the site sees as a stretch ends, on its transaction.
pub(super) struct Stands {
    pub now: i64,
    /// What it was taken up under still holds ([`current`]).
    pub holds: bool,
    /// Every message it read is still kept.
    pub all_there: bool,
    /// [`Claim::gives_up`].
    pub gives_up: bool,
}

/// What a stretch gave, written: where, and the lines let go with it.
pub(super) struct Wrote {
    pub present: Audience,
    pub updates: ChatMemoryUpdates,
    pub let_go: Vec<i32>,
}

/// How a stretch ended, for once it is committed.
pub(super) struct Ended {
    pub outcome: String,
    pub judge: bool,
    pub after: keep::After,
    pub wrote: Option<Wrote>,
    pub gave_back: Option<settling::Kept>,
}

/// What a stretch gives, not yet written.
struct Gives {
    updates: ChatMemoryUpdates,
    settled: Vec<Vec<String>>,
    /// The lines it read; none of a group's.
    read: Option<Vec<(keep::At, i32)>>,
    /// The line it ended within.
    partway: Option<(i32, usize)>,
    let_go: Vec<i32>,
}

/// The stretch `job` holds ends as `result` came: written on `tx` when the
/// core says so, and `job` as it is then.
pub(super) async fn finish(
    tx: &sea_orm::DatabaseTransaction,
    job: &mut Job,
    result: Result<Effect, Failure>,
    stands: Stands,
) -> anyhow::Result<Ended> {
    let Some(waiting) = queued(job) else {
        anyhow::bail!("wrong memory job kind");
    };
    let next = next(job);
    let mut gives = None;
    let came = match result {
        Ok(Effect::Paused) => keep::Came::Paused,
        Ok(Effect::Stale) => keep::Came::Stale,
        Ok(Effect::NoChange) => keep::Came::NoChange,
        Ok(Effect::Settle {
            updates,
            settled,
            rest,
        }) => {
            gives = Some(Gives {
                updates,
                settled,
                read: None,
                partway: None,
                let_go: Vec::new(),
            });
            keep::Came::Settled {
                rest,
                lets_go: false,
            }
        }
        // Gone over from what was said: written as any stretch is, and what
        // it read kept on the job with it.
        Ok(Effect::SettledFromLines {
            updates,
            settled,
            rest,
            read,
            partway,
            let_go,
        }) => {
            let lets_go = !let_go.is_empty();
            gives = Some(Gives {
                updates,
                settled,
                read: Some(read),
                partway,
                let_go,
            });
            keep::Came::Settled { rest, lets_go }
        }
        Ok(Effect::Chat(_) | Effect::Stranger { .. }) => {
            anyhow::ensure!(!stands.holds, "wrong memory job kind");
            keep::Came::Stale
        }
        Err(failure) => keep::Came::Failed(failed(&failure)),
    };
    let mut one = keep::Finish {
        queued: &waiting,
        next: next.as_ref(),
        now: stands.now,
        came,
        holds: stands.holds,
        all_there: stands.all_there,
        gives_up: stands.gives_up,
        wrote: None,
    };
    let done = loop {
        match keep::finish(one) {
            keep::Finished::Done(done) => break *done,
            keep::Finished::Write => {
                let Some(gives) = &gives else {
                    anyhow::bail!("a stretch with nothing to write");
                };
                one.wrote = Some(write(tx, job, gives).await?);
            }
        }
    };
    let wrote = match (gives, &job.data) {
        (Some(gives), Some(Payload::Settle { present, .. })) if done.after.nodes => Some(Wrote {
            present: present.clone(),
            updates: gives.updates,
            let_go: gives.let_go,
        }),
        _ => None,
    };
    let (judge, mut after) = (done.judge, done.after);
    let gave_back = end(tx, job, done).await?;
    after.given_back &= gave_back.is_some();
    Ok(Ended {
        outcome: job.outcome.clone().unwrap_or_default(),
        judge,
        after,
        wrote,
        gave_back,
    })
}

/// What a stretch gives, on what she knows. Whether any of it was kept.
async fn write(
    tx: &sea_orm::DatabaseTransaction,
    job: &mut Job,
    gives: &Gives,
) -> anyhow::Result<bool> {
    if let Some(read) = &gives.read {
        let mut read = job.read.take().unwrap_or_default().with(read);
        read.partway = gives.partway;
        job.read = Some(read);
    }
    let Some(Payload::Settle { present, last, .. }) = &job.data else {
        anyhow::bail!("wrong memory job kind");
    };
    // What was put together is kept for good now, each note pointing at what
    // it was kept as: forgetting that takes the notes with it. The rest
    // stays a short note and fades.
    let kept = super::super::settle_chat_memory_on(
        tx,
        job.owner,
        *last,
        &gives.updates,
        &gives.settled,
        present,
    )
    .await?;
    judge_old(tx, job.owner, &gives.updates).await?;
    settling::not_brought_up(tx, &gives.let_go).await?;
    Ok(kept)
}
