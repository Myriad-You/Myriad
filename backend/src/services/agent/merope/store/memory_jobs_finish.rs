//! Ending a claim: a stale worker fenced off, and what it found committed
//! with its receipt in one transaction.

use super::*;

/// Fence stale workers and atomically commit both the memory and its receipt.
pub(in crate::services::agent::merope) async fn finish(
    db: &DatabaseConnection,
    claim: &Claim,
    result: Result<Effect, Failure>,
) -> anyhow::Result<()> {
    // What a line that only lets go took back is looked at again with that
    // line (`take_back_check`): its message, found before the transaction
    // takes a connection of its own.
    let said_alone = match (&result, &claim.job.data) {
        (
            Ok(Effect::Chat(update)),
            Some(Payload::Chat {
                input_at,
                present,
                user_text,
                lines,
                ..
            }),
        ) if update.updates.iter().any(|one| one.fact.is_none()) => {
            let from = lines.iter().min().copied().unwrap_or(*input_at);
            super::super::super::memory_nodes::take_back_check::their_line(
                db,
                claim.job.owner,
                present,
                user_text,
                from,
                *input_at,
            )
            .await
        }
        _ => None,
    };
    let tx = db.begin().await?;
    lock(&tx).await?;
    // Forgotten while it was gone over (forgetting takes this lock too):
    // what it gives may say what went, and is asked again without it.
    let all_there = match &result {
        Ok(Effect::SettledFromLines { read, partway, .. }) => {
            settling::all_there(&tx, read, *partway).await?
        }
        _ => true,
    };
    let now = now(&tx).await?;
    let space = claim.job.namespace();
    let Some(mut job) = registry::get::<Job>(&tx, space, &claim.id).await? else {
        return Ok(());
    };
    if job.token != claim.job.token || job.token.is_none() || job.lease <= now {
        return Ok(());
    }
    let holds = current(&tx, &job, true).await?;
    // How a stretch ends is the core's to say, with what holds.
    let is_stretch = matches!(job.data, Some(Payload::Settle { .. }));
    let result = if holds || is_stretch {
        result
    } else {
        Ok(Effect::Stale)
    };
    let outcome;
    let mut ended = None;
    // What was kept for good one by one, put on her nodes once it is written.
    let mut kept_as_they_were = None;
    match result {
        result if is_stretch => {
            let stands = stretch::Stands {
                now,
                holds,
                all_there,
                gives_up: claim.gives_up,
            };
            // Boxed, as its nodes are below.
            let end = Box::pin(stretch::finish(&tx, &mut job, result, stands)).await?;
            outcome = end.outcome.clone();
            ended = Some(end);
        }
        Err(failure)
            if failure.retryable() && job.attempts < MAX_ATTEMPTS
                || (failure.not_told() && !(failure.untold() && claim.gives_up))
                || job.until_done() =>
        {
            if let Some(counted) = failure.counted() {
                job.untold(counted, now);
            }
            let wait = if failure.not_told() {
                // Its own tries are not spent on it.
                job.attempts = job.attempts.saturating_sub(1);
                if failure.untold() && !failure.refused() && job.untold <= MAX_ATTEMPTS {
                    again_in(job.untold)
                } else if job.not_told() {
                    READ_AGAIN_EVERY
                } else {
                    UNTIL_DONE_EVERY
                }
            } else if failure.refused() && job.outcome == Some(failure.to_string()) {
                // Refused the last time too.
                READ_AGAIN_EVERY
            } else if job.attempts > MAX_ATTEMPTS {
                UNTIL_DONE_EVERY
            } else {
                again_in(job.attempts)
            };
            outcome = failure.to_string();
            if let (Some(data), Some(next)) = (&mut job.data, job.next.take()) {
                data.fold(next);
            }
            job.ready = now + wait;
            job.lease = 0;
            job.token = None;
            job.outcome = Some(outcome.clone());
        }
        Ok(Effect::Paused) => {
            // Put back as it was, to wait with the rest while she is off:
            // what came meanwhile with it, and this try not counted.
            outcome = "paused".to_string();
            if let (Some(data), Some(next)) = (&mut job.data, job.next.take()) {
                data.fold(next);
            }
            job.attempts = job.attempts.saturating_sub(1);
            job.lease = 0;
            job.token = None;
            job.outcome = Some(outcome.clone());
        }
        result => {
            outcome = match result {
                Ok(Effect::Chat(mut update)) => {
                    let Some(Payload::Chat {
                        input_at,
                        present,
                        for_good,
                        lines,
                        ..
                    }) = &job.data
                    else {
                        anyhow::bail!("wrong memory job kind");
                    };
                    if *for_good {
                        // Written down one by one, it may be days later: what
                        // it keeps is of these lines.
                        update.correct_by_what_is_told();
                        settling::of_lines(&tx, job.owner, present, &mut update, lines).await?;
                    }
                    if let Some(said) = said_alone {
                        update.taken_back_in = (0..update.updates.len())
                            .map(|index| (index, said))
                            .collect();
                    }
                    if super::super::apply_chat_memory_updates_on(
                        &tx,
                        job.owner,
                        *input_at,
                        &update,
                        present,
                        if *for_good {
                            super::super::Keep::Lasting
                        } else {
                            super::super::Keep::Note
                        },
                    )
                    .await?
                    {
                        judge_old(&tx, job.owner, &update).await?;
                        // Kept for good: on her nodes as what a stretch
                        // keeps is.
                        if *for_good {
                            kept_as_they_were = Some(settling::Kept {
                                owner: job.owner,
                                present: present.clone(),
                                facts: update
                                    .updates
                                    .iter()
                                    .filter_map(|one| one.fact.as_deref())
                                    .map(super::super::super::ingest::compact_summary)
                                    .collect(),
                            });
                        }
                        "applied".into()
                    } else {
                        "stale_or_duplicate".into()
                    }
                }
                Ok(Effect::Stranger { previous, note }) => {
                    let Some(Payload::Stranger {
                        venue, stranger, ..
                    }) = &claim.job.data
                    else {
                        anyhow::bail!("wrong memory job kind");
                    };
                    super::super::super::strangers::apply_note(
                        &tx,
                        venue,
                        stranger,
                        previous.as_deref(),
                        note.as_ref(),
                    )
                    .await?;
                    "applied".into()
                }
                Ok(Effect::Stale) => {
                    job.data = None;
                    "stale".into()
                }
                Ok(Effect::NoChange) => "no_change".into(),
                Ok(Effect::Paused) => unreachable!("put back above"),
                Ok(Effect::Settle { .. } | Effect::SettledFromLines { .. }) => {
                    anyhow::bail!("wrong memory job kind")
                }
                Err(failure) => failure.to_string(),
            };
            let count = match &claim.job.data {
                Some(Payload::Stranger { exchanges, .. }) => exchanges.len(),
                _ => 0,
            };
            consume(&mut job, count, now, &outcome);
            promote_next(&mut job, now);
        }
    }
    if space == ASKED_NAMESPACE && job.data.is_none() {
        // Done: nothing of it waits.
        registry::delete(&tx, space, &claim.id).await?;
    } else {
        save(&tx, &claim.id, &job, now).await?;
    }
    if ended.as_ref().is_some_and(|ended| ended.judge) {
        judge_lines(&tx, &claim.job).await?;
    }
    tx.commit().await?;
    let after = match &ended {
        Some(ended) => ended.after,
        None => myriad_memory::keep::After {
            look_again: outcome != "paused" && matches!(claim.job.data, Some(Payload::Chat { .. })),
            ..Default::default()
        },
    };
    // A stretch gone over is looked at next for how names are read aloud,
    // apart from her memory and its queue.
    if after.names {
        super::super::super::readings::learn_later(&claim.job);
    }
    // What they took back here (or before, with no answer yet) is looked at
    // again, now that letting it go is committed.
    if after.look_again {
        look_again(db, job.owner).await;
    }
    tracing::info!(job = claim.id, attempt = claim.job.attempts, %outcome, "[Merope] memory job");
    if is_stretch && outcome != "paused" {
        crate::services::agent::alive::settled(&outcome);
    }
    let (wrote, gave_back) = ended.map_or((None, None), |ended| (ended.wrote, ended.gave_back));
    if let Some(stretch::Wrote {
        present,
        updates,
        let_go,
    }) = wrote
    {
        if after.hide {
            super::super::super::memory_nodes::forget::hide_lines_let_go(db, job.owner, &let_go)
                .await;
        }
        let owner = crate::services::principal::site_owner_id(db)
            .await
            .ok()
            .flatten();
        // Boxed: in the debug build the site runs, the whole chain down to the
        // model call would otherwise be laid out in this frame's stack.
        Box::pin(super::super::super::memory_nodes::facts::settled(
            db, job.owner, owner, &present, &updates,
        ))
        .await;
    }
    if let Some(kept) = kept_as_they_were.or(gave_back) {
        kept.on_nodes(db).await;
    }
    Ok(())
}

/// What waits for a second look, looked at now, apart from the tick: its
/// answers hold up no other job.
async fn look_again(db: &DatabaseConnection, owner: i32) {
    use super::super::super::memory_nodes::take_back_check;
    #[cfg(test)]
    take_back_check::go_over(db, owner).await;
    #[cfg(not(test))]
    {
        let db = db.clone();
        super::super::super::background::spawn("what was taken back, looked at", async move {
            take_back_check::go_over(&db, owner).await;
        });
    }
}
