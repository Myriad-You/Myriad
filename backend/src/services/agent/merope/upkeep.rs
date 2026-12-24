//! Upkeep of what the site keeps of her, apart from her own life: her life
//! (`life`) is her parent end's, and pauses while that end is a device or
//! offline (Q6); this goes on regardless, since it only keeps the site's
//! records in shape.
//!
//! - **Her affect changes.** Once a day, each person's recorded changes
//!   older than they are kept are folded into where replay starts and then
//!   dropped (`store::fold_old_affect_changes`): the owner's after
//!   [`OWNER_CHANGES_KEPT`](super::store::OWNER_CHANGES_KEPT), everyone
//!   else's after [`OTHERS_CHANGES_KEPT`](super::store::OTHERS_CHANGES_KEPT).
//! - **When what she knows would come to mind.** Facts kept before they
//!   came with it get it, a few at a time (`chat_remember::cues`).
//! - **Where on her nodes what she knows goes.** What she knows of someone
//!   in private and is on no node yet is sorted onto them, a batch at a
//!   time (`memory_nodes::sorting`).
//! - **Her nodes.** The nodes due are gone over (`memory_nodes::upkeep`).
//! - **The owner's lines by meaning.** Their private talk without vectors
//!   is given them, a batch a request (`chat_near::fill_behind`).
//! - **Every memory by meaning.** Memories in use without a vector under
//!   the model in use are given one, a piece a request
//!   (`memory::meaning::fill_every`): after the model changes, all of them.

use std::sync::{LazyLock, Mutex};

use chrono::NaiveDate;
use sea_orm::DatabaseConnection;

/// The day her affect changes were last folded, so a day folds once.
static FOLDED_ON: LazyLock<Mutex<Option<NaiveDate>>> = LazyLock::new(|| Mutex::new(None));

pub async fn tick(db: DatabaseConnection) {
    if super::is_enabled().await {
        super::chat_remember::cues::write_missing(&db).await;
        super::memory_nodes::sorting::sort_missing(&db).await;
        super::memory_nodes::upkeep::at_upkeep(&db).await;
        // The owner's private talk given vectors before their next turn, so
        // their first words have lines to be near (`chat_near`).
        if let Some(owner) = super::call::site_owner().await {
            super::chat_near::fill_behind(db.clone(), owner);
        }
        // On her managed runner; a run still under way from the last upkeep
        // is left to finish (`fill_every` runs one at a time), and one the
        // runner has no room for waits for the next upkeep.
        let every = db.clone();
        let _ = super::background::spawn("memories' vectors", async move {
            crate::services::agent::memory::meaning::fill_every(&every).await;
        });
    }
    let today = super::clock::today();
    if FOLDED_ON.lock().is_ok_and(|folded| *folded == Some(today)) {
        return;
    }
    // The owner's are kept apart from everyone else's; without knowing who
    // that is, nothing is folded until it is known.
    let Some(owner) = super::call::site_owner().await else {
        return;
    };
    match super::store::fold_old_affect_changes(&db, Some(owner)).await {
        Ok(folded) => {
            if folded > 0 {
                tracing::info!(folded, "[Merope] old affect changes folded");
            }
            if let Ok(mut done) = FOLDED_ON.lock() {
                *done = Some(today);
            }
        }
        // Tried again at the next tick.
        Err(error) => tracing::warn!(%error, "[Merope] could not fold old affect changes"),
    }
}
