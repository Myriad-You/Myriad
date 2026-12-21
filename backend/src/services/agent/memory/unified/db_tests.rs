use super::*;
use sea_orm::{ConnectionTrait, DatabaseConnection};

pub(super) async fn temp_db() -> Option<DatabaseConnection> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let mut options = sea_orm::ConnectOptions::new(url);
    options.max_connections(1).sqlx_logging(false);
    let db = sea_orm::Database::connect(options).await.unwrap();
    let ddl = crate::db::schema_check::AGENT_MEMORIES_DDL
        .replace("CREATE TABLE IF NOT EXISTS", "CREATE TEMP TABLE")
        .replace("REFERENCES users(id) ON DELETE CASCADE", "");
    db.execute_unprepared(&ddl).await.unwrap();
    Some(db)
}

pub(super) fn fact(user_id: i32, content: &str) -> NewMemory {
    NewMemory {
        user_id,
        kind: MemoryKind::Fact,
        content: content.into(),
        evidence: Some(content.into()),
        speaker: Speaker::User,
        source: "chat",
        audience: Audience::private(user_id),
        importance: 0.5,
        concepts: Vec::new(),
    }
}

#[tokio::test]
async fn remember_recall_and_supersede_stay_within_the_person() {
    let Some(db) = temp_db().await else {
        return;
    };
    let first = remember(&db, fact(7, "prefers saffron tea")).await.unwrap();
    assert!(first.is_some());
    assert!(
        remember(&db, fact(7, "  prefers   saffron tea "))
            .await
            .unwrap()
            .is_none(),
        "the same fact is stored once"
    );
    remember(&db, fact(7, "works night shifts")).await.unwrap();
    remember(&db, fact(8, "prefers saffron tea")).await.unwrap();

    let tea = recall(
        &db,
        7,
        &Audience::private(7),
        Some("tea"),
        &MemoryKind::ABOUT_PERSON,
        8,
    )
    .await
    .unwrap();
    // Learned moments apart, the night shifts come along by association;
    // user 8's identical fact is never in the graph at all.
    assert_eq!(
        tea.iter()
            .map(|memory| memory.content.as_str())
            .collect::<Vec<_>>(),
        vec!["prefers saffron tea", "works night shifts"]
    );
    assert!(tea.iter().all(|memory| memory.user_id == Some(7)));

    assert!(
        recall(&db, 7, &Audience::private(8), None, &[], 8)
            .await
            .unwrap()
            .is_empty(),
        "user 8 is not in the audience of user 7's memories"
    );

    let saffron: Vec<String> = active(&db, 7, &[])
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.content == "prefers saffron tea")
        .map(|row| row.id)
        .collect();
    assert_eq!(retire(&db, 7, &saffron, "superseded").await.unwrap(), 1);
    let left = recall(&db, 7, &Audience::private(7), None, &[], 8)
        .await
        .unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].content, "works night shifts");
    assert!(
        remember(&db, fact(7, "prefers saffron tea"))
            .await
            .unwrap()
            .is_some(),
        "a retired fact may be learned again"
    );
}

#[tokio::test]
async fn a_group_and_a_private_chat_never_share_what_they_heard() {
    let Some(db) = temp_db().await else {
        return;
    };
    let group = Audience::group("telegram:-100123", 7);
    remember(&db, fact(7, "私下说过在准备跳槽")).await.unwrap();
    let mut said_in_group = fact(7, "周五想去吃火锅");
    said_in_group.audience = group.clone();
    assert!(remember(&db, said_in_group).await.unwrap().is_some());
    let mut someone_else = fact(8, "周五要加班");
    someone_else.audience = Audience::group("telegram:-100123", 8);
    remember(&db, someone_else).await.unwrap();
    let mut same_words = fact(7, "私下说过在准备跳槽");
    same_words.audience = group.clone();
    assert!(
        remember(&db, same_words).await.unwrap().is_some(),
        "said again in front of the group, the group now shares it"
    );

    let in_group: Vec<String> = recall(&db, 7, &group, None, &[], 8)
        .await
        .unwrap()
        .into_iter()
        .map(|memory| memory.content)
        .collect();
    assert!(in_group.contains(&"周五想去吃火锅".to_string()));
    assert!(
        in_group.contains(&"周五要加班".to_string()),
        "whoever said it in the group"
    );
    assert_eq!(
        in_group
            .iter()
            .filter(|content| content.contains("跳槽"))
            .count(),
        1,
        "only the copy the group heard"
    );
    let in_private: Vec<String> = recall(&db, 7, &Audience::private(7), None, &[], 8)
        .await
        .unwrap()
        .into_iter()
        .map(|memory| memory.content)
        .collect();
    assert_eq!(
        in_private,
        vec!["私下说过在准备跳槽"],
        "the group's memories stay there"
    );
    let other_group = Audience::group("telegram:-100999", 7);
    assert!(
        recall(&db, 7, &other_group, None, &[], 8)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn her_own_days_belong_to_no_one_and_are_kept_once() {
    let Some(db) = temp_db().await else {
        return;
    };
    let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 24).unwrap();
    assert!(
        write_own_day(&db, day, "今天陪了好几个人聊天，有点累。")
            .await
            .unwrap()
    );
    assert!(
        !write_own_day(&db, day, "另一个版本").await.unwrap(),
        "one entry per day"
    );
    let days = own_days(&db, 3).await.unwrap();
    assert_eq!(days.len(), 1);
    assert_eq!(days[0].content, "今天陪了好几个人聊天，有点累。");
    assert_eq!(days[0].user_id, None);
    remember(&db, fact(7, "养了一只猫")).await.unwrap();
    assert!(
        recall(&db, 7, &Audience::private(7), None, &[], 8)
            .await
            .unwrap()
            .iter()
            .all(|memory| memory.user_id == Some(7)),
        "her days never come back as a memory about someone"
    );
}

#[tokio::test]
async fn old_memories_get_concepts_only_once_and_only_for_their_person() {
    let Some(db) = temp_db().await else {
        return;
    };
    let id = remember(&db, fact(7, "养了一只猫叫年糕"))
        .await
        .unwrap()
        .unwrap();
    remember(&db, fact(8, "喜欢茶")).await.unwrap();
    let mut people = people_without_concepts(&db, 10).await.unwrap();
    people.sort();
    assert_eq!(people, vec![7, 8]);
    let cat = || {
        vec![Concept {
            name: "猫".into(),
            aliases: vec!["喵".into()],
        }]
    };
    assert!(
        !fill_concepts(&db, 8, &id, cat()).await.unwrap(),
        "not 8's memory"
    );
    assert!(fill_concepts(&db, 7, &id, cat()).await.unwrap());
    assert!(
        !fill_concepts(&db, 7, &id, cat()).await.unwrap(),
        "already filled"
    );
    assert!(without_concepts(&db, 7, 10).await.unwrap().is_empty());
    let found = recall(&db, 7, &Audience::private(7), Some("喵呢"), &[], 8)
        .await
        .unwrap();
    assert_eq!(found[0].id, id);
}

#[tokio::test]
async fn only_what_comes_to_her_mind_counts_as_recalled_not_what_is_read_behind_it() {
    let Some(db) = temp_db().await else {
        return;
    };
    let id = remember(&db, fact(7, "has a cat called Niangao"))
        .await
        .unwrap()
        .unwrap();
    let uses = |db: DatabaseConnection, id: String| async move {
        agent_memories::Entity::find_by_id(id)
            .one(&db)
            .await
            .unwrap()
            .unwrap()
            .access_count
    };
    let present = Audience::private(7);
    let ask = || recall(&db, 7, &present, Some("cat"), &MemoryKind::ABOUT_PERSON, 8);
    assert_eq!(ask().await.unwrap().len(), 1);
    assert_eq!(uses(db.clone(), id.clone()).await, 1);
    // Read behind the scenes (keeping facts, reflecting, deciding): found,
    // and not made any readier for it.
    assert_eq!(quietly(ask()).await.unwrap().len(), 1);
    assert_eq!(uses(db.clone(), id).await, 1);
}

#[tokio::test]
async fn a_group_keeps_its_freshest_in_view_and_the_talk_brings_back_an_older_one() {
    let Some(db) = temp_db().await else {
        return;
    };
    let venue = "group:onebot:42";
    for content in [
        "周五晚上一起打麻将，输的人唱歌",
        "群主的咖啡永远是冰美式",
        "复读机比赛",
        "早安接龙",
    ] {
        remember_in_venue(&db, venue, content, "{}", "bit")
            .await
            .unwrap();
    }
    remember_in_venue(&db, "group:onebot:7", "麻将三缺一", "{}", "bit")
        .await
        .unwrap();
    let kept = |rows: Vec<agent_memories::Model>| {
        rows.into_iter().map(|row| row.content).collect::<Vec<_>>()
    };
    assert_eq!(
        kept(fresh_and_brought(&db, venue, "bit", 2, Some("今晚谁来打麻将"), 2).await),
        ["早安接龙", "复读机比赛", "周五晚上一起打麻将，输的人唱歌"]
    );
    assert_eq!(
        kept(fresh_and_brought(&db, venue, "bit", 2, Some("今天天气不错"), 2).await),
        ["早安接龙", "复读机比赛"]
    );
    assert_eq!(
        kept(fresh_and_brought(&db, venue, "bit", 2, None, 2).await),
        ["早安接龙", "复读机比赛"]
    );
}

#[tokio::test]
async fn from_other_groups_comes_only_what_is_theirs_and_never_the_private() {
    let Some(db) = temp_db().await else {
        return;
    };
    let in_group = |venue: &str, content: &str| NewMemory {
        audience: Audience::group(venue, 7),
        ..fact(7, content)
    };
    remember(&db, in_group("onebot:1", "下个月要去大阪"))
        .await
        .unwrap();
    remember(&db, in_group("onebot:2", "在学吉他"))
        .await
        .unwrap();
    remember(&db, fact(7, "私下说的事")).await.unwrap();
    remember(
        &db,
        NewMemory {
            audience: Audience::group("onebot:1", 8),
            ..fact(8, "别人的事")
        },
    )
    .await
    .unwrap();
    let theirs = in_other_groups(&db, Some(7), "group:onebot:2", &["chat"], 10).await;
    let contents: Vec<&str> = theirs.iter().map(|row| row.content.as_str()).collect();
    assert_eq!(contents, ["下个月要去大阪"]);

    let marker = "\"who\":\"onebot:42\"";
    for venue in ["group:onebot:1", "group:onebot:2", "group:telegram:3"] {
        remember_in_venue(
            &db,
            venue,
            &format!("{venue} 的笔记"),
            &format!("{{{marker},\"name\":\"阿木\"}}"),
            "stranger",
        )
        .await
        .unwrap();
    }
    let noted = unowned_elsewhere(&db, "group:onebot:2", "stranger", marker, 10)
        .await
        .unwrap();
    let mut venues: Vec<&str> = noted.iter().map(|row| row.venue.as_str()).collect();
    venues.sort();
    assert_eq!(venues, ["group:onebot:1", "group:telegram:3"]);
}

#[tokio::test]
async fn a_memory_comes_to_mind_by_when_it_was_kept_for_and_is_said_as_it_was() {
    let Some(db) = temp_db().await else {
        return;
    };
    let wants = remember(&db, fact(7, "想找人一起练日语口语"))
        .await
        .unwrap()
        .unwrap();
    remember(&db, fact(7, "养了一只叫年糕的猫")).await.unwrap();
    assert!(
        keep_cues(&db, &wants, &["有人问有什么文化活动推荐时".into()])
            .await
            .unwrap()
    );
    assert!(!keep_cues(&db, &wants, &["再写一次".into()]).await.unwrap());
    let recalled = recall(
        &db,
        7,
        &Audience::private(7),
        Some("最近有什么文化活动推荐吗"),
        &MemoryKind::ABOUT_PERSON,
        1,
    )
    .await
    .unwrap();
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].content, "想找人一起练日语口语");
    let missing: Vec<String> = without_cues(&db, 7, &["chat"], 10)
        .await
        .into_iter()
        .map(|row| row.content)
        .collect();
    assert_eq!(missing, ["养了一只叫年糕的猫"]);
}

#[tokio::test]
async fn what_was_done_comes_back_only_when_what_is_asked_names_it() {
    let Some(db) = temp_db().await else {
        return;
    };
    let done = |content: &str| NewMemory {
        user_id: 7,
        kind: MemoryKind::Done,
        content: content.into(),
        evidence: Some(r#"{"asked":"x"}"#.into()),
        speaker: Speaker::Agent,
        source: "work",
        audience: Audience::private(7),
        importance: 0.4,
        concepts: Vec::new(),
    };
    remember(
        &db,
        done("2026-10-01 Done for them: 把周报按日期整理成表格"),
    )
    .await
    .unwrap();
    remember(
        &db,
        done("2026-10-02 Done for them: 订了下周去大阪的新干线"),
    )
    .await
    .unwrap();
    remember(&db, fact(7, "喜欢靠窗的座位")).await.unwrap();
    let present = Audience::private(7);
    let named: Vec<String> = named_done(&db, 7, &present, "上次那份周报", 2)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.content)
        .collect();
    assert_eq!(named, ["2026-10-01 Done for them: 把周报按日期整理成表格"]);
    assert!(
        named_done(&db, 7, &present, "今天天气怎么样", 2)
            .await
            .unwrap()
            .is_empty(),
        "nothing done is brought up when nothing names it"
    );
    // Not someone else's, and not with what she knows of them.
    assert!(
        named_done(&db, 8, &Audience::private(8), "周报", 2)
            .await
            .unwrap()
            .is_empty()
    );
    let about = recall(&db, 7, &present, None, &MemoryKind::ABOUT_PERSON, 8)
        .await
        .unwrap();
    assert!(about.iter().all(|row| row.kind != "done"));
}

#[tokio::test]
async fn what_she_knows_most_about_them_stays_where_it_was_heard() {
    let Some(db) = temp_db().await else {
        return;
    };
    let about = |user_id: i32, content: &str, subject: &str, audience: &Audience| NewMemory {
        audience: audience.clone(),
        concepts: vec![Concept {
            name: subject.into(),
            aliases: Vec::new(),
        }],
        ..fact(user_id, content)
    };
    let private = Audience::private(7);
    let group = Audience::group("telegram:-100123", 7);
    for line in ["养了一只猫叫年糕", "年糕怕吸尘器", "年糕上周打了疫苗"] {
        remember(&db, about(7, line, "年糕", &private))
            .await
            .unwrap();
    }
    for line in ["在群里说在学吉他", "吉他换了新弦", "吉他想换琴"] {
        remember(&db, about(7, line, "吉他", &group)).await.unwrap();
    }
    // Someone else in the group, much talked of, is not who they are.
    let other = Audience::group("telegram:-100123", 8);
    for line in ["他在跑马拉松", "马拉松跑进四小时", "马拉松下月比赛"] {
        remember(&db, about(8, line, "马拉松", &other))
            .await
            .unwrap();
    }

    let mine: Vec<String> = always_known(&db, 7, &private)
        .await
        .unwrap()
        .into_iter()
        .map(|memory| memory.content)
        .collect();
    assert_eq!(mine.len(), 1);
    assert!(mine[0].contains("年糕"));
    let there: Vec<String> = always_known(&db, 7, &group)
        .await
        .unwrap()
        .into_iter()
        .map(|memory| memory.content)
        .collect();
    assert_eq!(
        there.len(),
        1,
        "the group's own, not the private nor the other member's"
    );
    assert!(there[0].contains("吉他"));
    assert!(always_known(&db, 0, &private).await.unwrap().is_empty());
}

#[tokio::test]
async fn the_mind_wanders_only_over_their_own_and_not_back_to_a_recent_thought() {
    let Some(db) = temp_db().await else {
        return;
    };
    let about = |user_id: i32, content: &str, subjects: &[&str]| NewMemory {
        concepts: subjects
            .iter()
            .map(|name| Concept {
                name: (*name).into(),
                aliases: Vec::new(),
            })
            .collect(),
        ..fact(user_id, content)
    };
    remember(&db, about(7, "养了一只猫叫年糕", &["猫", "年糕"]))
        .await
        .unwrap();
    remember(&db, about(7, "年糕怕吸尘器", &["年糕"]))
        .await
        .unwrap();
    remember(&db, about(7, "喜欢乌龙茶", &["茶"]))
        .await
        .unwrap();
    remember(&db, about(8, "年糕是他的狗", &["年糕"]))
        .await
        .unwrap();
    let private = Audience::private(7);
    let ids: std::collections::HashMap<String, String> =
        rows_for(&db, 7, &private, &MemoryKind::ABOUT_PERSON)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.content, row.id))
            .collect();
    let now = super::super::utc_now();
    let thought_at: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>> = [(
        ids["年糕怕吸尘器"].clone(),
        now - chrono::Duration::hours(1),
    )]
    .into();
    for roll in [0.0, 0.3, 0.6, 0.99] {
        let mut drawn = std::iter::repeat(roll);
        let landed = wander(
            &db,
            7,
            &private,
            &Priming::default(),
            &thought_at,
            &mut || drawn.next().unwrap(),
        )
        .await
        .unwrap();
        if let Some(landed) = landed {
            assert_ne!(
                landed.memory.content, "年糕怕吸尘器",
                "thought of an hour ago"
            );
            assert_ne!(landed.memory.content, "年糕是他的狗", "someone else's");
        }
    }
    // Long enough ago, it may come to mind again.
    let long_ago: std::collections::HashMap<String, chrono::DateTime<chrono::Utc>> =
        [(ids["年糕怕吸尘器"].clone(), now - chrono::Duration::days(4))].into();
    let mut drawn = std::iter::repeat(0.0);
    let landed = wander(
        &db,
        7,
        &private,
        &Priming::default(),
        &long_ago,
        &mut || drawn.next().unwrap(),
    )
    .await
    .unwrap()
    .expect("from the newest it drifts to the cat");
    assert_ne!(landed.memory.content, "年糕是他的狗");
    assert!(
        wander(
            &db,
            0,
            &private,
            &Priming::default(),
            &long_ago,
            &mut || 0.5
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn the_site_fades_only_what_it_wrote() {
    let Some(db) = temp_db().await else {
        return;
    };
    let first = remember(&db, fact(7, "养了一只猫")).await.unwrap().unwrap();
    // As many as the site keeps, and three another end wrote, least
    // important of all: the first to go, were they the site's.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories \
         SELECT (jsonb_populate_record(NULL::agent_memories, to_jsonb(m) \
           || jsonb_build_object('id', 'site_' || g, 'content', 'SITE ' || g))).* \
         FROM agent_memories m, generate_series(1, {MAX_ACTIVE_PER_USER}) g WHERE m.id = '{first}'; \
         INSERT INTO agent_memories \
         SELECT (jsonb_populate_record(NULL::agent_memories, to_jsonb(m) \
           || jsonb_build_object('id', 'mac_' || g, 'content', 'MAC ' || g, 'origin', 'mac', \
                                 'source', '{SYNC_SOURCE}', 'importance', 0))).* \
         FROM agent_memories m, generate_series(1, 3) g WHERE m.id = '{first}'"
    ))
    .await
    .unwrap();
    fade_excess(&db, 7).await.unwrap();
    let count = |sql: &str| {
        let db = &db;
        let sql = sql.to_string();
        async move {
            db.query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                sql,
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap()
        }
    };
    assert_eq!(
        count(
            "SELECT count(*) AS n FROM agent_memories WHERE origin = 'mac' AND invalid_at IS NULL"
        )
        .await,
        3,
        "what another end wrote is that end's to let go"
    );
    assert_eq!(
        count(
            "SELECT count(*) AS n FROM agent_memories WHERE origin = 'site' AND invalid_at IS NULL"
        )
        .await,
        MAX_ACTIVE_PER_USER as i64
    );
    // Her own doings fade with time: only those the site wrote.
    for (id, origin) in [("own_site", "site"), ("own_mac", "mac")] {
        let written = remember_own(&db, id, "{}", Vec::new(), OWN_EXPERIENCE)
            .await
            .unwrap()
            .unwrap();
        db.execute_unprepared(&format!(
            "UPDATE agent_memories SET id = '{id}', origin = '{origin}', \
             created_at = now() - interval '30 days' WHERE id = '{written}'"
        ))
        .await
        .unwrap();
    }
    let (faded, _) =
        fade_own_experiences(&db, chrono::Duration::days(7), chrono::Duration::days(365))
            .await
            .unwrap();
    assert_eq!(faded, 1);
    assert_eq!(
        count(
            "SELECT count(*) AS n FROM agent_memories WHERE id = 'own_mac' AND invalid_at IS NULL"
        )
        .await,
        1
    );
}

/// What a memory carries beside its words (the lines it rests on, when it
/// happened, the path that wrote it) is never read for what she says:
/// recall gives back the same with it as without, and what is remembered
/// is written by `remember` under its own name.
#[tokio::test]
async fn what_a_memory_carries_changes_nothing_recalled() {
    use sea_orm::TransactionTrait;
    let Some(db) = temp_db().await else {
        return;
    };
    let kept = remember(&db, fact(7, "prefers saffron tea"))
        .await
        .unwrap()
        .unwrap();
    remember(&db, fact(7, "works night shifts")).await.unwrap();
    remember(&db, fact(7, "drinks tea after the night shift"))
        .await
        .unwrap();
    let written_by: Option<String> = db
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT written_by FROM agent_memories WHERE id = $1",
            [kept.clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "written_by")
        .unwrap();
    assert_eq!(
        written_by.as_deref(),
        Some(provenance::written_by::REMEMBER)
    );
    // Read in a transaction rolled back, so the first reading does not
    // change what the second reads.
    let recalled = |db: DatabaseConnection| async move {
        let txn = db.begin().await.unwrap();
        let mut out = Vec::new();
        for (asked, kinds) in [
            (Some("tea"), &MemoryKind::ABOUT_PERSON[..]),
            (Some("night"), &[][..]),
            (None, &[][..]),
        ] {
            out.push(
                recall(&txn, 7, &Audience::private(7), asked, kinds, 8)
                    .await
                    .unwrap(),
            );
        }
        out.push(active(&txn, 7, &[]).await.unwrap());
        txn.rollback().await.unwrap();
        out
    };
    let before = recalled(db.clone()).await;
    assert!(before.iter().any(|rows| !rows.is_empty()));
    db.execute_unprepared(
        "UPDATE agent_memories SET refs = '[\"message:1\", \"message:2\"]', \
         happened = '{\"from\": \"2026-10\"}', written_by = 'later@9'",
    )
    .await
    .unwrap();
    assert_eq!(recalled(db.clone()).await, before);
}
