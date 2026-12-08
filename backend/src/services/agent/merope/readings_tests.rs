use super::*;

fn reading(written: &str, lang: &str, said: &str) -> Reading {
    Reading {
        written: written.into(),
        lang: lang.into(),
        reading: said.into(),
    }
}

#[test]
fn a_name_is_read_as_learned_in_the_language_of_her_voice() {
    let readings = [
        reading("葵", "zh", "阿欧伊"),
        reading("葵", "ja", "あおい"),
        reading("Siobhan", "en", "shiv-awn"),
    ];
    assert_eq!(read_in("葵来了", &readings, "zh"), "阿欧伊来了");
    assert_eq!(read_in("葵さん", &readings, "ja"), "あおいさん");
    // Each language only its own.
    assert_eq!(read_in("Siobhan来了", &readings, "zh"), "Siobhan来了");
    assert_eq!(read_in("hi siobhan!", &readings, "en"), "hi shiv-awn!");
    // A common word is read the same way (the owner's call): a risk, listed.
    assert_eq!(read_in("向日葵", &readings, "zh"), "向日阿欧伊");
}

#[test]
fn a_latin_name_is_read_only_as_a_whole_word() {
    let readings = [reading("Ann", "en", "an")];
    assert_eq!(read_in("Ann and Anna", &readings, "en"), "an and Anna");
    assert_eq!(read_in("Joann", &readings, "en"), "Joann");
    assert_eq!(read_in("ANN.", &readings, "en"), "an.");
}

#[test]
fn the_longest_name_is_read_first() {
    let readings = [
        reading("瞳", "ja", "ひとみ"),
        reading("染川瞳", "ja", "そめかわひとみ"),
    ];
    assert_eq!(
        read_in("染川瞳と瞳", &readings, "ja"),
        "そめかわひとみとひとみ"
    );
}

#[test]
fn kana_says_japanese_and_tags_are_read_to_her_languages() {
    assert_eq!(spoken_in("葵さん", "zh"), "ja");
    assert_eq!(spoken_in("葵来了", "zh"), "zh");
    assert_eq!(spoken_in("hello", "en"), "en");
    assert_eq!(lang_of("ja-JP"), "ja");
    assert_eq!(lang_of("EN"), "en");
    assert_eq!(lang_of("zh-Hans"), "zh");
    assert_eq!(lang_of("fr"), "zh");
    assert_eq!(lang_of(""), "zh");
}

#[test]
fn in_another_s_private_talk_only_their_own_name_is_taken() {
    let names = vec!["染川 瞳".to_string(), "hitomi".to_string()];
    assert!(of_their_name("瞳", &names));
    assert!(of_their_name("染川瞳", &names));
    assert!(of_their_name("Hitomi", &names));
    assert!(!of_their_name("葵", &names));
    // Only a name of theirs, or part of one: not a longer one holding it.
    assert!(!of_their_name("Alice", &["al".to_string()]));
    assert!(!of_their_name("Ann", &["annabelle".to_string()]));
    assert!(!of_their_name("a", &["a b".to_string()]));
    assert!(of_their_name("siobhan", &["Siobhan Lee".to_string()]));
    assert!(!of_their_name("小葵和阿城", &["小葵".to_string()]));
    assert!(!of_their_name(" ", &names));
    assert!(!of_their_name("葵", &[]));
}

#[test]
fn who_told_her_is_weighed_by_where() {
    assert_eq!(told_by("looked_up", "web", None, 1), ToldBy::LookedUp);
    assert_eq!(told_by("told", "group", Some(1), 1), ToldBy::SiteOwner);
    assert_eq!(
        told_by("told", "others_private", Some(2), 1),
        ToldBy::NameOwner
    );
    assert_eq!(told_by("corrected", "group", Some(2), 1), ToldBy::Someone);
    assert_eq!(told_by("told", "group", None, 1), ToldBy::Someone);
    assert_eq!(learned_in(&Audience::private(1), 1, 1), "own_private");
    assert_eq!(learned_in(&Audience::private(2), 2, 1), "others_private");
    assert_eq!(learned_in(&Audience::group("qq:1", 2), 2, 1), "group");
}

/// In another's private talk she learns only their own name, and the
/// owner's list shows no one there; read aloud, it is what she learned.
#[tokio::test]
async fn in_another_s_private_talk_she_learns_only_their_name() {
    use crate::services::agent::merope::chat_lines::tests::{OTHER, line, schema, session};
    use crate::services::channel_group::g0;
    let Some(schema) = schema("name_readings").await else {
        return;
    };
    let db = &schema.db;
    db.execute_unprepared("UPDATE users SET display_name = '小葵' WHERE id = 7")
        .await
        .unwrap();
    session(db, "theirs", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    line(
        db,
        "theirs",
        "user",
        "我叫小葵，葵念 aoi；我朋友 Siobhan 念 shiv-awn",
        12,
        None,
    )
    .await;
    line(db, "theirs", "assistant", "记住了", 11, None).await;
    let answer = r#"{"readings":[
        {"written":"小葵","reading":"小阿欧伊","lang":"zh","corrected":false,"common_word":false},
        {"written":"Siobhan","reading":"shiv-awn","lang":"en","corrected":false,"common_word":false}
    ]}"#;
    let mut world = g0::World::new(0.5);
    world
        .models
        .entry("name_readings".into())
        .or_default()
        .push_back(Some(answer.to_string()));
    g0::enter(world);
    let now = crate::clock::now().fixed_offset();
    let (from, last) = (
        now - chrono::Duration::minutes(13),
        now - chrono::Duration::minutes(11),
    );
    // The stretch as the queue holds it, so what fences it holds.
    let data = crate::services::agent::merope::memory_jobs::Payload::Settle {
        present: Audience::private(OTHER),
        from,
        last,
        heard: vec![],
    };
    crate::services::agent::merope::store::memory_jobs::enqueue(
        db,
        "readings_test",
        OTHER,
        data,
        None,
    )
    .await
    .unwrap();
    let job = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT payload FROM runtime_registry WHERE record_id = 'readings_test'",
        ))
        .await
        .unwrap()
        .expect("the job is queued");
    let job = serde_json::from_value(job.try_get("", "payload").unwrap()).unwrap();
    let learned = learn(db, OTHER, &Audience::private(OTHER), from, last, &job).await;
    let _ = g0::leave();
    assert!(learned.is_ok());
    let list = listed(db).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].written, "小葵");
    assert_eq!(list[0].learned_in, "others_private");
    assert_eq!(list[0].source, "told");
    assert_eq!(list[0].told_by, None);
    let readings = all(db).await.unwrap();
    assert_eq!(read_in("小葵你好", &readings, "zh"), "小阿欧伊你好");
    assert!(delete(db, list[0].id).await.unwrap());
    assert!(all(db).await.unwrap().is_empty());
    schema.drop().await;
}
