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
    let targets = live::Targets {
        space: Some(providers.space_name.clone()),
        image: Some(format!(
            "{}/{}",
            providers.generation.provider, providers.generation.model
        )),
    };
    let (id, new) = claim_as(&db, claim, make.phase(), stage, total, targets)
        .await
        .map_err(StartError::Claim)?;
    if !new {
        return Ok((id, false));
    }
    tracing::info!(job = %id, outfit = ?lineage.outfit_id, "turn keyforms started");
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
    let task_id = id.clone();
    tokio::spawn(async move {
        let work = run_recorded(db.clone(), task_id.clone(), providers);
        live::run_job(db.clone(), task_id.clone(), work, meta).await;
    });
    Ok((id, true))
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
