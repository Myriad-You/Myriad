//! 任务的结束：做完的存档进主人的存储（不存档的结果另放一处，按记录也取得到：`results`）、交给导入；站点设定的任务在主立绘已经换了时记成失败；
//! 取消的就此停下；结束的样子和它的步骤写进任务记录：该存档却没存成的记 `notKept`，
//! 每一步都从缓存取、什么服务也没问的记 `fromCache`。
//!
//! 每一次跑把结果写在它自己的名字下（存档用这一次跑自己的 id，`results` 带上第几次），记录指向
//! 写成结束的那一次跑的。结束写成了，才清主人旧的存档和结果；没写成这一次跑的（任务已经被
//! 别的跑接走、已经结束，或结束只能写成一个空的失败），这一次跑删掉自己写的，别的不动。

use super::*;

/// What a finished job's result must still be true of to be kept and handed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Holds {
    /// The site persona's master in the job's slot is still the one the job
    /// was made from (`ArchiveMeta`'s), as the import requires: the site's
    /// persona flow.
    PersonaMaster,
    /// Nothing outside the job: its result is its owner's as made.
    AsMade,
}

/// Ends `this` run of a job: kept in its owner's archive and handed out when
/// what it `Holds` still does, else failed. What it made is written under
/// this run's own names, and stays only when its end is written as given
/// (`Ended`): then the owner's older results are pruned; otherwise this run
/// removes what it wrote, and nothing else. What became of its end.
pub(super) async fn finish(
    db: &DatabaseConnection,
    this: &live::ThisRun,
    result: ApiResult<Made>,
    meta: ArchiveMeta,
) -> Ended {
    let task_id = this.id.as_str();
    let still_current = match this.holds {
        Holds::PersonaMaster => require_master_match(
            db,
            slot_of(meta.outfit_id.as_deref()),
            &meta.source_master_asset_id,
            meta.source_generation_fingerprint.as_deref(),
        )
        .await
        .map(|_| ()),
        Holds::AsMade => Ok(()),
    };
    let storage = this.owner.storage();
    match (result, still_current) {
        (Ok(made), Ok(_)) => {
            let meta = ArchiveMeta {
                master_media_type: made.master_media_type.clone(),
                redrawn: made.redrawn.clone(),
                figure: made.figure.clone(),
                body_motions: made
                    .figure
                    .is_some()
                    .then(|| body_turn::motions_of(&made.files.keyforms)),
                ..meta
            };
            // A tenant's job is kept whatever it made: its result is fetched
            // from the archive, never from a page that held it.
            let kept = made.keep || matches!(this.owner, rig_jobs::Owner::Tenant { .. });
            // A job fitted again from a kept one keeps the picture size it had.
            let picture_size = live::with_job(task_id, |job| job.picture_size)
                .flatten()
                .map(|(width, height)| [width, height]);
            let meta = ArchiveMeta {
                picture_size: picture_size.or(meta.picture_size),
                ..meta
            };
            let (archive_id, files) = if kept {
                match archive::write(&storage, meta.clone(), made.files).await {
                    (Ok(id), files) => (Some(id), files),
                    (Err(error), files) => {
                        // Handed out all the same; the record says it was not kept.
                        tracing::warn!(%error, job = %task_id, "turn keys could not be archived");
                        update(task_id, |job| job.not_kept = true);
                        (None, files)
                    }
                }
            } else {
                (None, made.files)
            };
            let ArchiveFiles {
                keyforms, baked, ..
            } = files;
            // A result not in the archive is kept for serving apart
            // (`results`), so that it is had from its record and not only
            // from this process.
            let apart = results::name_of(task_id, this.run.epoch);
            let (result_ref, baked, keyforms) = match archive_id.as_deref() {
                Some(id) => (Some(archive::result_ref(id)), baked, keyforms),
                None => match results::save(&storage, &apart, baked, keyforms).await {
                    (Ok(()), baked, keyforms) => {
                        (Some(results::result_ref(&apart)), baked, keyforms)
                    }
                    (Err(error), baked, keyforms) => {
                        tracing::warn!(%error, job = %task_id, "turn keys result could not be kept for serving");
                        (None, baked, keyforms)
                    }
                },
            };
            let written_apart = archive_id.is_none() && result_ref.is_some();
            // Served from where its record names it; held in this process
            // only when it could be kept nowhere.
            let held = result_ref
                .is_none()
                .then(|| (Arc::new(baked), Arc::new(keyforms)));
            update(task_id, |job| {
                job.stage = Stage::Done;
                if let Some((baked, keyforms)) = held {
                    job.psd = Some(baked);
                    job.keyforms = Some(keyforms);
                }
                job.archive_id = archive_id.clone();
                tracing::info!(job = %job.id, seconds = job.started.elapsed().as_secs(), archive = ?job.archive_id, "turn keyforms done");
            });
            let ended = end(db, this, rig_jobs::Ending::Succeeded { result_ref }).await;
            match (ended, archive_id) {
                (Ended::AsGiven, Some(id)) => {
                    // Named by its record now: listed, and pruned as any other.
                    if let Err(error) = archive::recorded(&storage, &id).await {
                        tracing::warn!(%error, job = %task_id, "turn keys archive could not be marked recorded; settled later");
                    }
                    archive::pruned_after(&storage, &meta).await
                }
                (Ended::AsGiven, None) => results::prune(&storage).await,
                (Ended::NotThisRuns | Ended::Otherwise, archive_id) => {
                    let removed = match archive_id {
                        Some(id) => archive::remove(&storage, &id).await,
                        None if written_apart => results::remove(&storage, &apart).await,
                        None => Ok(false),
                    };
                    if let Err(error) = removed {
                        tracing::warn!(%error, job = %task_id, "turn keys of a run whose end was not written could not be removed");
                    }
                }
                // Whether its end was written is not known: what the record
                // may name stays.
                (Ended::Unknown, _) => {}
            }
            ended
        }
        (Err((_, Json(error))), _) | (_, Err((_, Json(error)))) => {
            update(task_id, |job| {
                tracing::warn!(job = %job.id, ?error, "turn keyforms failed");
                job.stage = Stage::Failed;
                job.error = Some(error.clone());
            });
            let ending = rig_jobs::Ending::Failed {
                code: error["code"].as_str().map(str::to_owned),
                message: error["error"].as_str().map(str::to_owned),
                detail: error,
            };
            end(db, this, ending).await
        }
    }
}

/// A cancelled run's end: what it was waiting on let go (`live::run_job`).
/// What became of it.
pub(super) async fn cancelled(db: &DatabaseConnection, this: &live::ThisRun) -> Ended {
    update(&this.id, |job| {
        tracing::info!(job = %job.id, seconds = job.started.elapsed().as_secs(), "turn keyforms cancelled");
        job.stage = Stage::Failed;
        job.error = Some(pickup::cancelled_error());
    });
    end(db, this, rig_jobs::Ending::Cancelled).await
}

/// What became of the end a run wrote (`end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ended {
    /// Written as given: the record is this run's end.
    AsGiven,
    /// Written, but not as given: a bare failure (`unwritable`).
    Otherwise,
    /// Not written: the job is not this run's any more, or had ended.
    NotThisRuns,
    /// Not known: given up on as the process stopped.
    Unknown,
}

/// The pauses between tries at writing a job's end: growing, then at the
/// keeper's cadence for as long as the process lives.
const END_PAUSES: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
const END_PAUSE_AFTER: Duration = Duration::from_secs(10);

/// `this` run's end written to its record, with its steps as far as they can
/// be; fenced by the run, so that a run whose job was taken from it writes
/// nothing (`Ended::NotThisRuns`). While the database fails it, it is tried
/// again for as long as the process lives, its keeper renewing the lease
/// meanwhile (`keeper::keep`): a finished, paid result is never left without
/// its record. A try whose write was committed but whose answer was lost is
/// found written by the next (`rig_jobs::Ended::WrittenBefore`), and is this
/// run's end as written. A process stopping gives up (`Ended::Unknown`); its
/// job is let go at its exit (`rig_jobs::release_at_exit`: put back to be run
/// again, or failed as interrupted). A success over a job failed as
/// interrupted while it ran on is recorded all the same: its result was paid
/// for and kept.
///
/// An end the database refuses for what it says (`rig_jobs::refused_for_good`)
/// the same way `REFUSED_TRIES` times in a row would be refused forever: the
/// job is then written failed with nothing but a generic code, so that its
/// place is freed.
pub(super) async fn end(
    db: &DatabaseConnection,
    this: &live::ThisRun,
    ending: rig_jobs::Ending,
) -> Ended {
    let id = this.id.as_str();
    let (progress, from_cache) = live::with_job(id, |job| (job.progress(), job.all_from_cache()))
        .unwrap_or_else(|| (json!({}), false));
    let mut ending = ending;
    let mut progress = progress;
    if matches!(ending, rig_jobs::Ending::Succeeded { .. }) {
        done(&mut progress);
        if from_cache {
            progress["fromCache"] = json!(true);
        }
    }
    let mut tries = 0usize;
    let mut refused: Option<(String, usize)> = None;
    let mut as_given = true;
    let written = |as_given: bool| {
        if as_given {
            Ended::AsGiven
        } else {
            Ended::Otherwise
        }
    };
    loop {
        // A step that cannot be written does not hold back the end.
        if let Err(error) = live::write_steps(db, this).await {
            tracing::warn!(%error, job = %id, "turn keyforms steps could not be written at its end");
        }
        match rig_jobs::finish(db, id, &this.run, ending.clone(), &progress).await {
            Ok(rig_jobs::Ended::Written) => return written(as_given),
            Ok(rig_jobs::Ended::WrittenBefore) => {
                tracing::info!(job = %id, "turn keyforms end was written by an earlier try whose answer was lost");
                return written(as_given);
            }
            Ok(rig_jobs::Ended::Reconciled) => {
                tracing::warn!(job = %id, "turn keyforms job ended after it was taken for interrupted; its success is recorded");
                return written(as_given);
            }
            Ok(rig_jobs::Ended::Superseded) => {
                tracing::warn!(job = %id, "turn keyforms end of a run its job was taken from; not written");
                return Ended::NotThisRuns;
            }
            Ok(rig_jobs::Ended::Already) => {
                tracing::info!(job = %id, "turn keyforms job had ended already");
                return Ended::NotThisRuns;
            }
            Err(error) if rig_jobs::stopping() => {
                tracing::error!(%error, job = %id, "turn keyforms end could not be written before the process stopped");
                return Ended::Unknown;
            }
            Err(error) => {
                let said = error.to_string();
                refused = match refused.take() {
                    Some((before, times)) if before == said => Some((before, times + 1)),
                    _ if rig_jobs::refused_for_good(&error) => Some((said, 1)),
                    _ => None,
                };
                if refused
                    .as_ref()
                    .is_some_and(|(_, times)| *times >= REFUSED_TRIES)
                {
                    tracing::error!(%error, job = %id, "turn keyforms end refused for good; written as a bare failure");
                    ending = unwritable();
                    progress = json!({});
                    refused = None;
                    as_given = false;
                    continue;
                }
                let pause = END_PAUSES.get(tries).copied().unwrap_or(END_PAUSE_AFTER);
                tries += 1;
                tracing::warn!(%error, job = %id, tries, "turn keyforms end could not be written; trying again");
                tokio::time::sleep(pause).await;
            }
        }
    }
}

/// How often an end refused the same way for good is tried before it is
/// written as a bare failure (`unwritable`).
const REFUSED_TRIES: usize = 3;

/// A job's end that could not be written as it was: failed, with nothing of
/// it but a generic code.
fn unwritable() -> rig_jobs::Ending {
    rig_jobs::Ending::Failed {
        code: Some("turn_keyforms_end_unwritable".into()),
        message: Some("The turn keys job ended, but how could not be recorded".into()),
        detail: json!({
            "error": "The turn keys job ended, but how could not be recorded",
            "code": "turn_keyforms_end_unwritable"
        }),
    }
}

/// A succeeded job's progress as it ended: all its work done, whatever stage
/// it last showed (a step from the cache shows none of its own).
fn done(progress: &mut Value) {
    let Some(progress) = progress.as_object_mut() else {
        return;
    };
    progress.insert("stage".into(), json!("done"));
    if let Some(total) = progress.get("total").cloned() {
        progress.insert("done".into(), total);
    }
    if let Some(body) = progress.get_mut("body").and_then(Value::as_object_mut) {
        body.insert("stage".into(), json!("done"));
        if let Some(total) = body.get("total").cloned() {
            body.insert("done".into(), total);
        }
    }
}
