//! Process-owned reclamation, including workers that never receive HTTP requests.
use std::time::Duration;

/// The job lives on the process job runner, so shutdown drains it with the
/// other background jobs; dropping the guard also stops it.
pub(crate) struct MemoryCleanup(crate::services::jobs::JobHandle);

impl Drop for MemoryCleanup {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(crate) fn start() -> MemoryCleanup {
    MemoryCleanup(crate::services::jobs::jobs().periodic(
        "memory cleanup",
        crate::services::jobs::Every::new(Duration::from_secs(60)),
        reclaim,
    ))
}

#[cfg_attr(feature = "hotpath", hotpath::measure)]
async fn reclaim() {
    use crate::services::{agent, ai_task_runtime, analyzer};
    crate::api::github_stars::cleanup_cache();
    crate::api::game_presence::cleanup_cache();
    analyzer::cleanup_shape_memo();
    crate::services::library_items::cleanup_library_assembly_cache();
    crate::services::tapp_api_service::cleanup_response_cache().await;
    agent::consciousness::cleanup_attention();
    agent::memory::meaning::cleanup_embedding_caches();
    crate::services::oauth::state::cleanup_used_nonces().await;
    crate::api::merope_rig::cleanup_verified_packages().await;
    if tokio::time::timeout(
        Duration::from_secs(30),
        crate::api::merope_rig::prune_edit_image_partials(),
    )
    .await
    .is_err()
    {
        tracing::warn!("edit image partial sweep timed out");
    }
    if tokio::time::timeout(
        Duration::from_secs(30),
        agent::executor::task_store::cleanup_retained_state(),
    )
    .await
    .is_err()
    {
        tracing::warn!("Agent memory cleanup persistence timed out");
    }
    crate::services::discord_bot::cleanup_channel_types().await;
    ai_task_runtime::cleanup_local_tasks().await;
    if let Ok(db) = crate::services::process_db::database() {
        if tokio::time::timeout(
            Duration::from_secs(30),
            crate::api::merope_rig::prune_supplied_pictures(&db),
        )
        .await
        .is_err()
        {
            tracing::warn!("supplied picture pruning timed out");
        }
        if tokio::time::timeout(
            Duration::from_secs(30),
            crate::api::merope_rig::cleanup_staged_parts(&db),
        )
        .await
        .is_err()
        {
            tracing::warn!("staged part search cleanup timed out");
        }
        match tokio::time::timeout(
            Duration::from_secs(30),
            crate::services::media::maintain(&db),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "media maintenance failed"),
            Err(_) => tracing::warn!("media maintenance timed out"),
        }
    }
}
