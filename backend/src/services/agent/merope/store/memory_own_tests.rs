//! What she says about herself is hers: kept once, naming no one, and
//! brought back by talk that touches it. Said in a group, whoever she is
//! talking to; said in private, only in that private chat.

use super::*;
use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::{self, Audience, Concept};
use crate::services::agent::merope::chat_remember::{ChatMemoryUpdates, Said};

#[tokio::test]
async fn what_she_says_of_herself_is_kept_where_she_said_it() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "store_own_said").await;
    let db = schema.db.clone();
    let user_id = (Uuid::new_v4().as_u128() % 1_000_000_000) as i32 + 1;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username) VALUES ({user_id}, 'own_said_{user_id}')"
    ))
    .await
    .unwrap();
    let (_, state) = update_affect(&db, user_id, true, AffectChange::utterance())
        .await
        .unwrap();
    let input_at = state.last_user_message_at.unwrap();
    let updates = ChatMemoryUpdates {
        said: vec![
            Said {
                said: "我在追《北窗》，看到第五集".into(),
                evidence: "刚看到第五集".into(),
                hers: true,
                concepts: vec![Concept {
                    name: "北窗".into(),
                    aliases: vec!["North Window".into()],
                }],
            },
            Said {
                said: "我推荐了「夜航」这首歌".into(),
                evidence: "试试「夜航」".into(),
                hers: false,
                concepts: Vec::new(),
            },
        ],
        ..Default::default()
    };
    let apply = |updates: ChatMemoryUpdates, present: Audience| {
        let db = db.clone();
        async move {
            let transaction = db.begin().await.unwrap();
            let kept = apply_chat_memory_updates_on(
                &transaction,
                user_id,
                input_at,
                &updates,
                &present,
                Keep::Note,
            )
            .await
            .unwrap();
            transaction.commit().await.unwrap();
            kept
        }
    };
    let here = Audience::private(user_id);
    assert!(apply(updates.clone(), here.clone()).await);
    let hers = agent_memories::Entity::find()
        .filter(agent_memories::Column::Source.eq(myriad_merope::own_said::SOURCE))
        .all(&db)
        .await
        .unwrap();
    assert_eq!(hers.len(), 1, "only what is about herself is hers");
    assert_eq!(hers[0].content, "我在追《北窗》，看到第五集");
    // Said in private, it stays in that private chat.
    assert_eq!(hers[0].user_id, Some(user_id));
    assert_eq!(hers[0].venue, "private");
    // What she told them stays where she said it.
    let told = agent_memories::Entity::find()
        .filter(agent_memories::Column::Source.eq(SAID_SOURCE))
        .all(&db)
        .await
        .unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].user_id, Some(user_id));
    // Said again, kept once.
    let again = ChatMemoryUpdates {
        said: vec![updates.said[0].clone()],
        ..Default::default()
    };
    assert!(!apply(again, here.clone()).await);
    // Talk that touches it brings it back there, and only there.
    let recalled = said_of_herself(&db, &here, "你看过《北窗》吗", 3).await;
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].said, "我在追《北窗》，看到第五集");
    assert!(myriad_merope::own_said::section(&recalled).is_some());
    assert!(
        said_of_herself(&db, &here, "今天吃什么", 3)
            .await
            .is_empty()
    );
    let someone_else = Audience::private(user_id + 1);
    let a_group = Audience::group("telegram:-100123", user_id);
    for elsewhere in [&someone_else, &a_group] {
        assert!(
            said_of_herself(&db, elsewhere, "你看过《北窗》吗", 3)
                .await
                .is_empty(),
            "{elsewhere:?}"
        );
    }
    // Said in a group, it is hers anywhere, with no one on it.
    let in_group = ChatMemoryUpdates {
        said: vec![Said {
            said: "我在读《白塔》，读到一半".into(),
            evidence: "读到一半".into(),
            hers: true,
            concepts: Vec::new(),
        }],
        ..Default::default()
    };
    assert!(apply(in_group, a_group.clone()).await);
    let own = unified::own_rows(&db, myriad_merope::own_said::SOURCE, 10)
        .await
        .unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].user_id, None);
    assert_eq!(own[0].venue, unified::OWN_VENUE);
    for anywhere in [&here, &someone_else, &a_group] {
        let recalled = said_of_herself(&db, anywhere, "《白塔》你读完没", 3).await;
        assert_eq!(recalled.len(), 1, "{anywhere:?}");
        assert_eq!(recalled[0].said, "我在读《白塔》，读到一半");
    }
}

/// What she said of herself is noted on her line it came from, and goes
/// when that line does, however it goes: with the line of theirs it
/// answered, in private, or in a group, where it was hers, no one's. It
/// takes no other line of hers that says the same.
#[tokio::test]
async fn what_she_said_of_herself_goes_with_her_line() {
    use crate::models::entities::agent_messages;
    use chrono::{DateTime, FixedOffset};
    let Some(url) = crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "store_own_said_gone").await;
    let db = schema.db.clone();
    let user_id = (Uuid::new_v4().as_u128() % 1_000_000_000) as i32 + 1;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username) VALUES ({user_id}, 'own_gone_{user_id}'); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
           created_at, last_active_at) VALUES \
         ('s_private', {user_id}, 't', '{{\"mode\":\"chat\"}}', 0, false, NOW(), NOW()), \
         ('s_group', {user_id}, 't', '{{\"mode\":\"chat\",\"venue\":\"telegram:-100123\"}}', \
           0, false, NOW(), NOW())"
    ))
    .await
    .unwrap();
    let (_, state) = update_affect(&db, user_id, true, AffectChange::utterance())
        .await
        .unwrap();
    let input_at = state.last_user_message_at.unwrap();
    let line = |session: &'static str, role: &'static str, text: &'static str, minutes: i32| {
        let db = db.clone();
        async move {
            let row = db
                .query_one_raw(sea_orm::Statement::from_sql_and_values(
                    sea_orm::DatabaseBackend::Postgres,
                    "INSERT INTO agent_messages (session_id, role, content, created_at) \
                     VALUES ($1, $2, $3, NOW() - $4 * INTERVAL '1 minute') \
                     RETURNING id, created_at",
                    [session.into(), role.into(), text.into(), minutes.into()],
                ))
                .await
                .unwrap()
                .unwrap();
            let id: i32 = row.try_get("", "id").unwrap();
            let at: DateTime<FixedOffset> = row.try_get("", "created_at").unwrap();
            (id, at)
        }
    };
    let apply = |said: &str, evidence: &str, from: (i32, DateTime<FixedOffset>), to: Audience| {
        let db = db.clone();
        let mut updates = ChatMemoryUpdates {
            said: vec![Said {
                said: said.into(),
                evidence: evidence.into(),
                hers: true,
                concepts: Vec::new(),
            }],
            ..Default::default()
        };
        updates.said_from.insert(
            evidence.to_string(),
            crate::services::agent::merope::chat_remember::Rests {
                first: from.1,
                lines: vec![from.0],
            },
        );
        async move {
            let transaction = db.begin().await.unwrap();
            let note = Keep::Note;
            let kept =
                apply_chat_memory_updates_on(&transaction, user_id, input_at, &updates, &to, note)
                    .await
                    .unwrap();
            transaction.commit().await.unwrap();
            kept
        }
    };
    let hers = || {
        agent_memories::Entity::find()
            .filter(agent_memories::Column::Source.eq(myriad_merope::own_said::SOURCE))
            .all(&db)
    };
    let told = |id: i32| {
        let db = db.clone();
        async move {
            db.query_one_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT COALESCE(metadata->>'told', '') AS told FROM agent_messages WHERE id = $1",
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<String>("", "told")
            .unwrap()
        }
    };

    // In private.
    let (asked, _) = line("s_private", "user", "你最近在看什么剧", 10).await;
    let answer = line("s_private", "assistant", "我在追《北窗》，刚看到第五集", 9).await;
    line("s_private", "user", "好看吗", 5).await;
    line("s_private", "assistant", "我在追《北窗》，刚看到第五集呢", 4).await;
    let here = Audience::private(user_id);
    assert!(apply("我在追《北窗》，看到第五集", "刚看到第五集", answer, here).await);
    let kept = hers().await.unwrap();
    assert_eq!(kept.len(), 1);
    assert!(told(answer.0).await.contains(&kept[0].id), "noted on her line");
    use crate::services::agent::memory::manage::forget_line;
    let gone = forget_line(&db, user_id, "s_private", asked)
        .await
        .unwrap()
        .unwrap();
    assert!(gone.iter().any(|line| line.id == answer.0));
    assert!(hers().await.unwrap().is_empty(), "it went with her line");
    let left: Vec<String> = agent_messages::Entity::find()
        .filter(agent_messages::Column::SessionId.eq("s_private"))
        .all(&db)
        .await
        .unwrap()
        .into_iter()
        .map(|line| line.content)
        .collect();
    assert_eq!(left.len(), 2, "her other line saying the same stays: {left:?}");

    // In a group, hers.
    let (asked, _) = line("s_group", "user", "你在读什么书", 10).await;
    let answer = line("s_group", "assistant", "我在读《白塔》，读到一半了", 9).await;
    let there = Audience::group("telegram:-100123", user_id);
    assert!(apply("我在读《白塔》，读到一半", "读到一半", answer, there).await);
    let kept = hers().await.unwrap();
    assert_eq!((kept.len(), kept[0].user_id), (1, None));
    assert!(told(answer.0).await.contains(&kept[0].id), "noted on her line");
    forget_line(&db, user_id, "s_group", asked)
        .await
        .unwrap()
        .unwrap();
    assert!(hers().await.unwrap().is_empty(), "it went with her line");
    schema.drop().await;
}
