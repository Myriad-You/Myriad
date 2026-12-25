//! How the site writes what the shared core says to: under its sources, and
//! as it says each row is.

use super::*;
use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::{self, Audience};
use crate::services::agent::merope::chat_remember::{ChatMemoryUpdates, Said as SheSaid};

/// The source each is kept under is written here for the site's own check
/// of its sources (`memory_sources_tests`), and in the core for every end: one.
#[test]
fn each_is_kept_under_the_source_the_core_says() {
    for (site, core) in [Keep::Note, Keep::LetGo, Keep::Lasting, Keep::Asked]
        .into_iter()
        .zip(keep::Keep::ALL)
    {
        assert_eq!(site.rules(), core);
        assert_eq!(site.source(), core.source(), "{core:?}");
    }
}

/// Kept for those here or for no one, a row of a talk is; what is hers alone
/// is never written as one.
#[test]
fn a_row_of_a_talk_is_kept_for_whom_the_core_says() {
    for here in [Audience::private(7), Audience::group("qq:1", 7)] {
        let kept_for = |by| heard_by(by, &here);
        assert_eq!(kept_for(keep::HeardBy::Here).unwrap(), here);
        assert_eq!(
            kept_for(keep::HeardBy::NoOne).unwrap(),
            Audience::private(unified::NO_ONE)
        );
        assert!(kept_for(keep::HeardBy::Own).is_err());
        assert!(kept_for(keep::HeardBy::AsOwnSaid).is_err());
    }
}

/// What is hers is written by the site's own ways of keeping it, which say
/// for themselves what kind it is, whose words, how much it matters and who
/// hears it: the same as the core says, in private and in a group.
#[tokio::test]
async fn what_is_hers_is_written_as_the_core_says() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"]) else {
        return;
    };
    for (present, venue) in [
        (Audience::private(7), "private"),
        (Audience::group("qq:1", 7), "group:qq:1"),
    ] {
        let schema = crate::db::IsolatedSchema::migrated(&url, "store_hers_as_said").await;
        let db = &schema.db;
        db.execute_unprepared("INSERT INTO users (id, username) VALUES (7, 'hers_as_said')")
            .await
            .unwrap();
        let (thing, told, own) = ("《远山》这部电影", "我推荐了「夜航」", "我在读《白塔》");
        let said = |said: &str, hers| SheSaid {
            said: said.into(),
            evidence: said.into(),
            hers,
            concepts: Vec::new(),
        };
        let updates = ChatMemoryUpdates {
            put_onto: vec![thing.into()],
            said: vec![said(told, false), said(own, true)],
            ..Default::default()
        };
        assert!(keep_what_she_said(db, 7, &updates, &present).await.unwrap());
        for (text, one) in [
            (thing, keep::Hers::PutOnto(thing)),
            (told, keep::Hers::Said(told)),
            (own, keep::Hers::OfHerself(own)),
        ] {
            let says = keep::apply_hers(&[], one).expect("written");
            let rows = agent_memories::Entity::find()
                .filter(agent_memories::Column::Content.eq(text))
                .all(db)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1, "{text}");
            let row = &rows[0];
            assert_eq!(row.kind, says.kind.as_str(), "{text}");
            assert_eq!(row.source, says.source, "{text}");
            assert_eq!(row.speaker, says.speaker.as_str(), "{text}");
            assert_eq!(row.importance, says.importance, "{text}");
            let hers = (None, unified::OWN_VENUE);
            let here = (Some(7), venue);
            let kept_for = match says.heard_by {
                keep::HeardBy::Here => here,
                keep::HeardBy::Own => hers,
                // `own_said::kept_for`.
                keep::HeardBy::AsOwnSaid if present.is_group() => hers,
                keep::HeardBy::AsOwnSaid => here,
                keep::HeardBy::NoOne => (Some(unified::NO_ONE), "private"),
            };
            assert_eq!((row.user_id, row.venue.as_str()), kept_for, "{text}");
        }
        schema.drop().await;
    }
}
