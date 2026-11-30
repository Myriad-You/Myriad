//! 开一个任务：领下它（`claim_as`），再在它自己的任务里从任务记录跑——归谁、从哪张图做、
//! 做成什么都从记录读回（`run_recorded`），生图和拆层服务用站点配置的。站点设定的页面从当前
//! 主立绘开（`start_as`），调用方自己带来的图从 `start_supplied` 开。

use super::*;

/// A job of `make` of a picture the owner supplied (`supplied::supply_within`),
/// claimed for `owner` and set running: nothing outside the job is checked
/// at its end. The picture's file is checked to be there under the claim
/// lock, the lock its removal holds (`supplied`). The job's id, and whether
/// this call claimed it (false: the one its key gave before, or the one
/// running already for the same picture).
pub(super) async fn start_supplied(
    db: DatabaseConnection,
    owner: rig_jobs::Owner,
    idempotency_key: Option<String>,
    picture: SuppliedPicture,
    make: Make,
    providers: Providers,
) -> Result<(String, bool), StartError> {
    let requires = picture.path(&owner.storage());
    let picture = PictureRef::from(picture);
    let input = JobInput::Picture {
        picture: picture.clone(),
        make,
    };
    let claim = Claim {
        owner: owner.clone(),
        idempotency_key,
        request: input.to_value(),
        subject: picture.name(),
        input,
        holds: Holds::AsMade,
        requires,
        run_spec: None,
    };
    start_claimed(db, claim, providers, Lineage::default()).await
}

/// Why a start did not set a job running: its claim refused
/// (`rig_jobs::ClaimError`), for the caller to answer in its own terms, or
/// an answer already made.
#[derive(Debug)]
pub(super) enum StartError {
    Claim(rig_jobs::ClaimError),
    Api(ApiError),
}

impl StartError {
    /// The start refused as the site answers its pages.
    pub(super) fn for_site(self) -> ApiError {
        match self {
            Self::Claim(error) => site_claim_error(error),
            Self::Api(error) => error,
        }
    }
}

/// The site lineage an archive of the job keeps: the full-body set it was
/// made for, and its master's generation contract.
#[derive(Default)]
pub(super) struct Lineage {
    pub(super) outfit_id: Option<String>,
    pub(super) fingerprint: Option<String>,
}

/// A job of a picture claimed as `claim` has it and, when it is new, set
/// running on its own task from what its record keeps (`run_recorded`).
/// Its caller has read the picture the input names before, so that a
/// picture that cannot be had refuses the start.
pub(super) async fn start_claimed(
    db: DatabaseConnection,
    claim: Claim,
    providers: Providers,
    lineage: Lineage,
) -> Result<(String, bool), StartError> {
    let JobInput::Picture { picture, make } = claim.input.clone() else {
        return Err(StartError::Api(internal_error(
            "a kept job is not started from a picture",
        )));
    };
    let (stage, total) = make.first_stage();
    let targets = targets_of(&providers);
    let meta = ArchiveMeta {
        id: archive::new_id(),
        created_at: crate::clock::now(),
        outfit_id: lineage.outfit_id,
        source_master_asset_id: picture.name(),
        source_generation_fingerprint: lineage.fingerprint,
        parent: None,
        master: String::new(),
        master_media_type: String::new(),
        generation_provider: providers.generation.provider.clone(),
        generation_model: providers.generation.model.clone(),
        prompts: turn_prompts().to_vec(),
        space: providers.space_name.clone(),
        redrawn: Vec::new(),
        bytes: 0,
        figure: None,
        body_motions: None,
        picture_size: None,
        canvas: None,
    };
    let spec = RunSpec {
        holds: claim.holds,
        archive: meta.clone(),
        provider: providers.generation.provider.clone(),
        model: providers.generation.model.clone(),
        space: providers.space_name.clone(),
        cache_version: cache::CACHE_VERSION.to_owned(),
        body: Some(body_turn::BodyPins::current()),
        canvas: Some(cache::decompose_key().0),
        decompose: Some(cache::decompose_key().1),
    };
    let claim = Claim {
        run_spec: Some(
            serde_json::to_value(&spec).map_err(|error| StartError::Api(internal_error(error)))?,
        ),
        ..claim
    };
    let (id, new) = claim_as(&db, claim, make.phase(), stage, total, targets)
        .await
        .map_err(StartError::Claim)?;
    if !new {
        return Ok((id, false));
    }
    // A tenant's job claimed while its pool has no place waits for one: it
    // is taken up from its record (`resume`), not run here now.
    let Some(this) = live::ThisRun::of(&id) else {
        tracing::info!(job = %id, "turn keyforms queued for a place");
        return Ok((id, true));
    };
    tracing::info!(job = %id, outfit = ?meta.outfit_id, "turn keyforms started");
    tokio::spawn(async move {
        let work = run_recorded(db.clone(), this.id.clone(), providers);
        live::run_job_within(db, this, work, meta, live::JOB_DEADLINE).await;
    });
    Ok((id, true))
}

/// Where a job's steps run, as its providers have them.
fn targets_of(providers: &Providers) -> live::Targets {
    live::Targets {
        space: Some(providers.space_name.clone()),
        image: Some(format!(
            "{}/{}",
            providers.generation.provider, providers.generation.model
        )),
    }
}

/// What a run of a job of a picture needs besides its input
/// (`rig_jobs::NewJob::run_spec`), kept at its start: what its result must
/// hold, the archive it is to be kept as (with the prompts its drawings were
/// made with), the providers it was started with (named only: their
/// credentials are the site's settings, read again by the run that resumes
/// it), the version its cache keys were made under, its body drawings'
/// prompts and cache tags, and the canvas and decomposition options its
/// cache keys and splits were made with. A run taken up again keeps to these
/// (`pinned_of`). A spec from before a field was kept is read as the only
/// value there was then: the first cache version, and this build's body
/// prompts, canvas and options.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunSpec {
    holds: Holds,
    archive: ArchiveMeta,
    provider: String,
    model: String,
    space: String,
    #[serde(default = "first_cache_version")]
    cache_version: String,
    #[serde(default)]
    body: Option<body_turn::BodyPins>,
    #[serde(default)]
    canvas: Option<String>,
    #[serde(default)]
    decompose: Option<String>,
}

fn first_cache_version() -> String {
    cache::FIRST_CACHE_VERSION.to_owned()
}

/// What a run taken up again keeps to, from its job's spec: its cache
/// version, when this build reads it (`cache::CACHE_VERSIONS_READ`), its
/// four prompts and its body drawings' (`body_turn::BodyPins`). The canvas
/// and decomposition options are not kept to but checked: a Space asked for
/// another canvas, or splits at other options, would not fit what the run
/// before made, and this build bakes and fits for its own; a job started
/// with others is not run again. None when this build cannot keep to the spec.
fn pinned_of(spec: &RunSpec) -> Option<live::Pinned> {
    if !cache::CACHE_VERSIONS_READ.contains(&spec.cache_version.as_str()) {
        return None;
    }
    let (canvas, decompose) = cache::decompose_key();
    if spec.canvas.as_ref().is_some_and(|kept| *kept != canvas)
        || spec
            .decompose
            .as_ref()
            .is_some_and(|kept| *kept != decompose)
    {
        return None;
    }
    let prompts: [String; 4] = spec.archive.prompts.clone().try_into().ok()?;
    Some(live::Pinned {
        cache_version: spec.cache_version.clone(),
        prompts,
        body: spec
            .body
            .clone()
            .unwrap_or_else(body_turn::BodyPins::current),
    })
}

/// The jobs put back to be run again (their process went away while they
/// ran: `rig_jobs::interrupt`) taken up by this process one by one and run
/// from their records, with the site's providers as `config` has them, each
/// within what is left of its deadline. The jobs whose lease lapsed are let
/// go first (`rig_jobs::interrupt_lapsed`). How many were taken up.
pub(crate) async fn resume(
    db: &DatabaseConnection,
    config: &crate::config::DynamicConfig,
) -> usize {
    // This process's runs that lost their jobs for good let them go first,
    // so that a run that never stops does not hold its job here forever.
    lost::abort_lost_runs(db).await;
    if let Err(error) = rig_jobs::interrupt_lapsed(db).await {
        tracing::warn!(%error, "rig jobs whose process went away could not be swept");
    }
    let mut taken = 0;
    loop {
        let row = match rig_jobs::pick_up(db, live::at_once()).await {
            Ok(Some(row)) => row,
            Ok(None) => return taken,
            Err(error) => {
                tracing::warn!(%error, "a rig job put back could not be taken up");
                return taken;
            }
        };
        taken += 1;
        resume_one(db, config, row).await;
    }
}

/// One job taken up again (`rig_jobs::pick_up`) set running from its record:
/// tracked as this process's run of it at the attempt it took, and run as
/// at its start, its archive its own (a run before it may have written one
/// under the id its record keeps). One whose record cannot rebuild its run
/// ends at once, failed as interrupted (the platform's own failure);
/// one whose providers the site no longer has as they were ends failed for
/// the platform's reasons too.
async fn resume_one(
    db: &DatabaseConnection,
    config: &crate::config::DynamicConfig,
    row: rig_jobs::JobRow,
) {
    let id = row.id.clone();
    let run = rig_jobs::Run::here(row.attempts);
    let spec = row
        .run_spec
        .clone()
        .and_then(|spec| serde_json::from_value::<RunSpec>(spec).ok());
    let input = row
        .pipeline_input
        .clone()
        .and_then(|input| serde_json::from_value::<JobInput>(input).ok());
    let (Some(owner), Some(spec), Some(JobInput::Picture { make, .. })) =
        (row.owner(), spec, input)
    else {
        tracing::error!(job = %id, "a rig job put back has no record to run it from; ended");
        unresumable(
            db,
            &id,
            &run,
            "The job's process went away and its record cannot run it again",
        )
        .await;
        return;
    };
    // Nothing of it runs, nor is paid for, unless this build can keep to
    // what its job started with.
    let Some(pinned) = pinned_of(&spec) else {
        let dropped = cache::CACHE_VERSIONS_DROPPED.contains(&spec.cache_version.as_str());
        tracing::error!(job = %id, cache_version = %spec.cache_version, dropped, canvas = ?spec.canvas, decompose = ?spec.decompose, "a rig job put back started with what this build cannot keep to; ended");
        unresumable(
            db,
            &id,
            &run,
            "The job's process went away and this version cannot run it again as it was started",
        )
        .await;
        return;
    };
    let (stage, total) = make.first_stage();
    let providers = resumed_providers(config, &owner, &spec).await;
    let targets = match &providers {
        Ok(providers) => targets_of(providers),
        Err(_) => live::Targets::default(),
    };
    let mut job = Job::new(
        id.clone(),
        make.phase(),
        stage,
        total,
        targets,
        owner.clone(),
        spec.holds,
    );
    job.epoch = row.attempts;
    // Its steps follow those of the runs before it in its record.
    job.first_step = rig_jobs::steps(db, &id)
        .await
        .map(|steps| steps.len())
        .unwrap_or(0);
    let this = live::ThisRun {
        id: id.clone(),
        run,
        owner,
        holds: spec.holds,
        cancel: job.cancel.clone(),
        ending: Default::default(),
        lost: Default::default(),
        pinned: Some(std::sync::Arc::new(pinned)),
    };
    live::track(job);
    let deadline = row
        .deadline_at
        .and_then(|at| (at - crate::clock::now()).to_std().ok())
        .unwrap_or_default();
    tracing::info!(job = %id, attempt = row.attempts, ?deadline, "turn keyforms taken up again");
    let db = db.clone();
    let meta = ArchiveMeta {
        id: archive::new_id(),
        ..spec.archive
    };
    tokio::spawn(async move {
        match providers {
            Ok(providers) => {
                let work = run_recorded(db.clone(), id, providers);
                live::run_job_within(db, this, work, meta, deadline).await;
            }
            Err(error) => {
                let work = async move { Err::<Made, _>(error) };
                live::run_job_within(db, this, work, meta, deadline).await;
            }
        }
    });
}

/// A job taken up again whose record cannot rebuild its run, or that this
/// build cannot keep to as it started, ended at once as `run`'s, saying
/// `message`: failed as interrupted, the platform's own failure, before
/// anything of it runs again or is paid for.
async fn unresumable(db: &DatabaseConnection, id: &str, run: &rig_jobs::Run, message: &str) {
    let ending = rig_jobs::Ending::Failed {
        code: Some(rig_jobs::INTERRUPTED.to_owned()),
        message: Some(message.to_owned()),
        detail: json!({ "error": message, "code": rig_jobs::INTERRUPTED }),
    };
    if let Err(error) = rig_jobs::finish(db, id, run, ending, &json!({})).await {
        // Its lease lapses unrenewed: the sweep lets it go again.
        tracing::warn!(%error, job = %id, "a rig job put back that cannot run again could not be ended");
    }
}

/// The providers a job taken up again runs with: the site's, as `config`
/// has them for the job's owner, when they are still the ones it started
/// with; else the platform's own failure.
async fn resumed_providers(
    config: &crate::config::DynamicConfig,
    owner: &rig_jobs::Owner,
    spec: &RunSpec,
) -> ApiResult<Providers> {
    let unavailable = || {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "The site's providers are not the ones the job started with",
                "code": "service_unavailable"
            })),
        )
    };
    let generation = image_generation::config_from_dynamic(config).map_err(|_| unavailable())?;
    let (client, space_name) = served::space_client_of(config, &owner.storage())
        .await
        .map_err(|_| unavailable())?;
    if (
        generation.provider.as_str(),
        generation.model.as_str(),
        space_name.as_str(),
    ) != (
        spec.provider.as_str(),
        spec.model.as_str(),
        spec.space.as_str(),
    ) {
        return Err(unavailable());
    }
    Ok(Providers {
        generation,
        client,
        space_name,
    })
}

/// A claimed job of a picture run from its record alone: whose it is (the
/// storage its cache and files go to) and its input (the picture, read from
/// where the input names it, and what is made of it); `providers` are the
/// site's, never kept on the record.
pub(super) async fn run_recorded(
    db: DatabaseConnection,
    id: String,
    providers: Providers,
) -> ApiResult<Made> {
    let (owner, input) = recorded(&db, &id).await?;
    #[cfg(test)]
    if let JobInput::Picture { picture, .. } = &input {
        super::live::tests::held_at_start(&picture.name()).await;
    }
    let JobInput::Picture { picture, make } = input else {
        return Err(internal_error("a kept job is not run from a picture"));
    };
    let storage = owner.storage();
    let reference = load_picture(&owner, &picture).await?;
    let picture_size = image::ImageReader::new(Cursor::new(reference.bytes.as_ref()))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    update_quietly(&id, |job| job.picture_size = picture_size);
    let Providers {
        generation,
        client,
        space_name,
    } = providers;
    let cache = TurnCache::for_master(
        &storage,
        &reference.bytes,
        &generation,
        &space_name,
        see_through::DecomposeOptions::default(),
    );
    // Each way of making it is a large future in a debug build: kept on the
    // heap, not on the stack of the thread that polls it.
    let result = match make {
        Make::Figure { head, body } => {
            let keys = FigureKeys { head, body };
            Box::pin(run_figure(
                &id,
                &storage,
                &generation,
                reference,
                &client,
                &space_name,
                keys,
            ))
            .await
        }
        Make::Plain => Box::pin(run_plain(&id, reference, &client, &cache)).await,
        Make::Bust => {
            let alone = HeadSplit::unwatched();
            Box::pin(run(&id, &generation, reference, &client, &cache, alone)).await
        }
    };
    prune_cache(cache_root(&storage), CACHE_KEEP).await;
    result
}

/// How often reading a job's record back is tried before its run gives up.
const RECORD_READS: usize = 3;

/// Whose a job is and what its steps run from, as its record keeps them.
pub(super) async fn recorded(
    db: &DatabaseConnection,
    id: &str,
) -> ApiResult<(rig_jobs::Owner, JobInput)> {
    let mut tries = 0;
    let row = loop {
        tries += 1;
        match rig_jobs::get(db, id).await {
            Ok(row) => break row,
            Err(error) if tries < RECORD_READS => {
                tracing::warn!(%error, job = %id, "turn keyforms record could not be read; trying again");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(error) => return Err(internal_error(error)),
        }
    };
    let row = row.ok_or_else(missing_job)?;
    let owner = row
        .owner()
        .ok_or_else(|| internal_error("the job's record names no owner this build knows"))?;
    let input = row
        .pipeline_input
        .ok_or_else(|| internal_error("the job's record keeps no input"))
        .and_then(|input| serde_json::from_value(input).map_err(internal_error))?;
    Ok((owner, input))
}
