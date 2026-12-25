//! How a stretch ends on the site, by the shared core's rules
//! (`myriad_memory::keep`): which ending comes before which, and what is
//! done once it is committed, a test a thing.

use super::super::super::{
    call,
    chat_remember::{ChatMemoryUpdate, ChatMemoryUpdates},
};
use super::*;
use crate::services::agent::memory::unified::Audience;

type At = chrono::DateTime<chrono::FixedOffset>;

async fn fixture() -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, "memory_jobs_ends").await;
    schema
        .db
        .execute_unprepared("INSERT INTO users (id, username) VALUES (7, 'memory_ends_test')")
        .await
        .unwrap();
    Some(schema)
}

fn ago(minutes: i64) -> At {
    crate::clock::now().fixed_offset() - chrono::Duration::minutes(minutes)
}

/// A private talk that began `minutes` ago, long enough to be over, taken
/// up.
async fn taken_up(db: &DatabaseConnection, minutes: i64) -> Claim {
    let at = ago(minutes);
    let talk = Payload::Settle {
        present: Audience::private(7),
        from: at,
        last: at,
        heard: Vec::new(),
    };
    enqueue(db, "settle", 7, talk, None).await.unwrap();
    claim(db).await.unwrap().expect("a stretch over")
}

async fn loaded(db: &DatabaseConnection) -> Job {
    registry::get(db, NAMESPACE, "settle")
        .await
        .unwrap()
        .unwrap()
}

/// The login it was taken up under goes.
async fn signed_out(db: &DatabaseConnection) {
    db.execute_unprepared("UPDATE users SET token_version = token_version + 1 WHERE id = 7")
        .await
        .unwrap();
}

fn told(fact: &str, supersedes: &[&str]) -> ChatMemoryUpdate {
    ChatMemoryUpdate {
        fact: Some(fact.into()),
        supersedes: supersedes.iter().map(|old| old.to_string()).collect(),
        evidence: Some(fact.into()),
        concepts: Vec::new(),
        cues: Vec::new(),
        topic: None,
        standing: Default::default(),
    }
}

/// Gone over from its lines `read`, some let go.
fn from_lines(updates: Vec<ChatMemoryUpdate>, read: &[(At, i32)], let_go: &[i32]) -> Effect {
    Effect::SettledFromLines {
        settled: vec![Vec::new(); updates.len()],
        updates: ChatMemoryUpdates {
            updates,
            ..Default::default()
        },
        rest: None,
        read: read.to_vec(),
        partway: None,
        let_go: let_go.to_vec(),
    }
}

/// Each memory, why it was let go of, and what holds it now.
async fn memories(
    db: &DatabaseConnection,
) -> std::collections::BTreeMap<String, (Option<String>, Option<String>)> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT old.content, old.invalid_reason, new.content AS held_by \
         FROM agent_memories old LEFT JOIN agent_memories new ON new.id = old.superseded_by"
                .to_string(),
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            (
                row.try_get("", "content").unwrap(),
                (
                    row.try_get("", "invalid_reason").unwrap(),
                    row.try_get("", "held_by").unwrap(),
                ),
            )
        })
        .collect()
}

/// She went off while it was gone over, and the login it was taken up under
/// is gone too: it is let go, with what it brought along, not put back.
#[tokio::test]
async fn letting_go_comes_before_putting_back() {
    let Some(schema) = fixture().await else {
        return;
    };
    let db = &schema.db;
    let first = taken_up(db, 120).await;
    let rejected = Err(Failure::Model(call::Failure::Rejected));
    finish(db, &first, rejected).await.unwrap();
    assert!(loaded(db).await.unread_from.is_some(), "left unread");
    let taken = taken_up(db, 30).await;
    assert!(taken.job.brought.is_some(), "brought along");
    signed_out(db).await;
    finish(db, &taken, Ok(Effect::Paused)).await.unwrap();
    let job = loaded(db).await;
    assert_eq!(job.outcome.as_deref(), Some("stale"));
    assert!(job.data.is_none(), "not put back");
    assert!(job.unread_from.is_none() && job.brought.is_none());
    assert_eq!((job.lease, job.token), (0, None));
    schema.drop().await;
}

/// A message it read forgotten while it was gone over, and the login it was
/// taken up under gone too: let go, not gone over again without it.
#[tokio::test]
async fn letting_go_comes_before_a_message_gone() {
    let Some(schema) = fixture().await else {
        return;
    };
    let db = &schema.db;
    let taken = taken_up(db, 30).await;
    signed_out(db).await;
    let effect = from_lines(vec![told("下周要搬家", &[])], &[(ago(30), -1)], &[]);
    finish(db, &taken, Ok(effect)).await.unwrap();
    let job = loaded(db).await;
    assert_eq!(job.outcome.as_deref(), Some("stale"));
    assert!(job.data.is_none(), "not gone over again");
    assert!(job.read.is_none(), "nothing of it read");
    assert!(memories(db).await.is_empty());
    schema.drop().await;
}

/// In one stretch, a fact kept and then changed: the later takes the place
/// of the one just written, and one told again is not written twice.
#[tokio::test]
async fn what_a_stretch_keeps_it_may_change_itself() {
    let Some(schema) = fixture().await else {
        return;
    };
    let db = &schema.db;
    let taken = taken_up(db, 30).await;
    let updates = vec![
        told("每周三上日语课", &[]),
        told("日语课改到周五", &["每周三上日语课"]),
        told("日语课改到周五", &[]),
    ];
    let effect = Effect::Settle {
        settled: vec![Vec::new(); updates.len()],
        updates: ChatMemoryUpdates {
            updates,
            ..Default::default()
        },
        rest: None,
    };
    finish(db, &taken, Ok(effect)).await.unwrap();
    assert_eq!(loaded(db).await.outcome.as_deref(), Some("applied"));
    let changed = "日语课改到周五".to_string();
    assert_eq!(
        memories(db).await,
        [
            (
                "每周三上日语课".to_string(),
                (Some("superseded".to_string()), Some(changed.clone())),
            ),
            (changed, (None, None)),
        ]
        .into()
    );
    let rows: i64 = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT count(*) AS n FROM agent_memories".to_string(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap();
    assert_eq!(rows, 2, "told again, not written twice");
    schema.drop().await;
}

/// How `job` ends as `result` came, nothing of it committed.
async fn ends(
    db: &DatabaseConnection,
    mut job: Job,
    result: Result<Effect, Failure>,
) -> stretch::Ended {
    let tx = db.begin().await.unwrap();
    lock(&tx).await.unwrap();
    let stands = stretch::Stands {
        now: crate::clock::now().timestamp(),
        holds: true,
        all_there: true,
        gives_up: false,
    };
    let ended = Box::pin(stretch::finish(&tx, &mut job, result, stands))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    ended
}

/// Every way a stretch ends, by name.
async fn every_end(db: &DatabaseConnection) -> Vec<(&'static str, stretch::Ended)> {
    let first = taken_up(db, 30).await.job;
    let last = Job {
        attempts: MAX_ATTEMPTS,
        ..first.clone()
    };
    let twice = Job {
        brought: Some(settling::Brought {
            since: ago(120),
            own: ago(30),
            times: 2,
        }),
        ..first.clone()
    };
    let timeout = || Err(Failure::Model(call::Failure::Timeout));
    let rejected = || Err(Failure::Model(call::Failure::Rejected));
    let moving = || vec![told("下周要搬家", &[])];
    let pass = Effect::Settle {
        updates: ChatMemoryUpdates {
            updates: moving(),
            ..Default::default()
        },
        settled: vec![Vec::new()],
        rest: Some(ago(20)),
    };
    let mut all = Vec::new();
    for (name, job, result) in [
        ("paused", &first, Ok(Effect::Paused)),
        ("tried again", &first, timeout()),
        ("out of tries", &last, timeout()),
        ("rejected", &first, rejected()),
        ("given back", &twice, rejected()),
        ("stale", &first, Ok(Effect::Stale)),
        ("nothing", &first, Ok(Effect::NoChange)),
        ("wrote", &first, Ok(from_lines(moving(), &[], &[]))),
        ("only let go", &first, Ok(from_lines(vec![], &[], &[-1]))),
        ("a pass", &first, Ok(pass)),
    ] {
        all.push((name, ends(db, job.clone(), result).await));
    }
    all
}

fn those(
    all: &[(&'static str, stretch::Ended)],
    which: impl Fn(&stretch::Ended) -> bool,
) -> Vec<&'static str> {
    all.iter()
        .filter(|(_, ended)| which(ended))
        .map(|(name, _)| *name)
        .collect()
}

/// How names are read aloud is looked at once a stretch is over, unless it
/// was let go; its lines are judged then too, let go or not.
#[tokio::test]
async fn names_are_looked_at_once_it_is_over_and_not_let_go() {
    let Some(schema) = fixture().await else {
        return;
    };
    let all = every_end(&schema.db).await;
    assert_eq!(
        those(&all, |ended| ended.after.names),
        [
            "out of tries",
            "rejected",
            "given back",
            "nothing",
            "wrote",
            "only let go"
        ]
    );
    assert_eq!(
        those(&all, |ended| !ended.judge),
        ["paused", "tried again", "a pass"]
    );
    schema.drop().await;
}

/// What they took back is looked at again however the stretch ended, but
/// for one put back. One with no line to look at is settled with no model
/// asked, so whether it still waits says whether it was looked at.
#[tokio::test]
async fn what_they_took_back_is_looked_at_however_it_ended() {
    let Some(schema) = fixture().await else {
        return;
    };
    let db = &schema.db;
    use crate::services::agent::memory::unified;
    let memory = unified::remember(
        db,
        unified::NewMemory {
            user_id: 7,
            kind: unified::MemoryKind::Fact,
            content: "想辞职".into(),
            evidence: None,
            speaker: unified::Speaker::User,
            source: "chat",
            audience: Audience::private(7),
            importance: 0.6,
            concepts: Vec::new(),
        },
    )
    .await
    .unwrap()
    .expect("kept");
    for (name, result, looked) in [
        ("paused", Ok(Effect::Paused), false),
        (
            "tried again",
            Err(Failure::Model(call::Failure::Timeout)),
            true,
        ),
        ("stale", Ok(Effect::Stale), true),
        ("nothing", Ok(Effect::NoChange), true),
        (
            "rejected",
            Err(Failure::Model(call::Failure::Rejected)),
            true,
        ),
    ] {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_takeback_check (user_id, memory_id, state, tries, at) \
             VALUES (7, $1, 'pending', 0, now()) \
             ON CONFLICT (user_id, memory_id) DO UPDATE SET state = 'pending', asked_at = NULL",
            [memory.clone().into()],
        ))
        .await
        .unwrap();
        // Each on its own: what one left waiting is not the next's.
        db.execute_unprepared("DELETE FROM runtime_registry WHERE record_id = 'settle'")
            .await
            .unwrap();
        let taken = taken_up(db, 30).await;
        finish(db, &taken, result).await.unwrap();
        let state: String = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT state FROM agent_takeback_check".to_string(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "state")
            .unwrap();
        assert_eq!(state != "pending", looked, "{name}: {state}");
    }
    schema.drop().await;
}

/// Lines they took back are hidden on her nodes once gone over, though it
/// kept nothing.
#[tokio::test]
async fn lines_taken_back_are_hidden_though_nothing_was_kept() {
    let Some(schema) = fixture().await else {
        return;
    };
    let all = every_end(&schema.db).await;
    assert_eq!(those(&all, |ended| ended.after.hide), ["only let go"]);
    let (_, ended) = all.iter().find(|(name, _)| *name == "only let go").unwrap();
    assert_eq!(ended.outcome, "no_change");
    assert_eq!(ended.wrote.as_ref().unwrap().let_go, [-1]);
    schema.drop().await;
}

/// Each pass gone over goes on her nodes, with how their life stands, one
/// that kept nothing too.
#[tokio::test]
async fn each_pass_gone_over_goes_on_her_nodes() {
    let Some(schema) = fixture().await else {
        return;
    };
    let all = every_end(&schema.db).await;
    assert_eq!(
        those(&all, |ended| ended.wrote.is_some()),
        ["wrote", "only let go", "a pass"]
    );
    let outcomes: Vec<&str> = (all.iter())
        .filter(|(_, ended)| ended.wrote.is_some())
        .map(|(_, ended)| ended.outcome.as_str())
        .collect();
    assert_eq!(outcomes, ["applied", "no_change", "applied"]);
    schema.drop().await;
}

/// What was brought along as often as it is and given back goes on her
/// nodes: only when it was.
#[tokio::test]
async fn only_what_was_given_back_goes_on_her_nodes_as_it_was() {
    let Some(schema) = fixture().await else {
        return;
    };
    let all = every_end(&schema.db).await;
    assert_eq!(
        those(&all, |ended| ended.gave_back.is_some()),
        ["given back"]
    );
    assert_eq!(those(&all, |ended| ended.after.given_back), ["given back"]);
    schema.drop().await;
}

/// How often she was asked how names in a stretch are read aloud, in the
/// scene she is in.
fn asked_of_names() -> usize {
    crate::services::channel_group::g0::with(|world| {
        (world.log.iter())
            .filter(|line| line["kind"] == "model" && line["what"]["operation"] == "name_readings")
            .count()
    })
    .expect("a scene")
}

/// To the end: a stretch over is looked at for how names are read aloud
/// once it is committed, one put back or let go is not.
#[tokio::test]
async fn only_a_stretch_over_is_asked_about_its_names() {
    use crate::services::agent::merope::chat_lines::tests::{line, session};
    use crate::services::channel_group::g0;
    let Some(schema) = fixture().await else {
        return;
    };
    let db = &schema.db;
    db.execute_unprepared("INSERT INTO users (id, username, is_owner) VALUES (1, 'owner', true)")
        .await
        .unwrap();
    session(db, "mine", 7, Some(r#"{"mode":"chat"}"#), false).await;
    // A minute before the stretch's last: the database's clock may be ahead.
    line(db, "mine", "user", "我叫小葵，葵念 aoi", 31, None).await;
    let mut world = g0::World::new(0.5);
    world.db = Some(db.clone());
    let none_new = Some(r#"{"readings":[]}"#.to_string());
    let answers = std::iter::repeat_n(none_new, 3).collect();
    world.models.insert("name_readings".into(), answers);
    g0::enter(world);
    for result in [Effect::Paused, Effect::Stale, Effect::NoChange] {
        db.execute_unprepared("DELETE FROM runtime_registry WHERE record_id = 'settle'")
            .await
            .unwrap();
        let taken = taken_up(db, 30).await;
        finish(db, &taken, Ok(result)).await.unwrap();
        // Asked apart from the queue: given time to be, or not to be.
        let over = loaded(db).await.outcome.as_deref() == Some("no_change");
        let tries = if over { 500 } else { 25 };
        let wait = std::time::Duration::from_millis(20);
        for _ in 0..tries {
            if asked_of_names() > 0 {
                break;
            }
            tokio::time::sleep(wait).await;
        }
        assert_eq!(asked_of_names(), usize::from(over), "over: {over}");
    }
    g0::leave();
    schema.drop().await;
}

/// The core names each failure by the word the site keeps it by, and takes
/// it for what the site does.
#[test]
fn the_core_names_each_failure_as_the_site_does() {
    use call::Failure as Site;
    for site in [
        Site::Unavailable,
        Site::Timeout,
        Site::Transport,
        Site::Upstream,
        Site::RateLimited,
        Site::Rejected,
        Site::Refused,
        Site::InvalidOutput,
        Site::StreamInterrupted,
        Site::Quota,
        Site::CutOff,
        Site::Unknown,
    ] {
        let core = stretch::model(site);
        assert_eq!(core.as_str(), site.to_string());
        assert_eq!(core.retryable(), site.retryable(), "{site}");
        assert_eq!(core.of_what_was_shown(), site.of_what_was_shown(), "{site}");
        for failure in [
            Failure::Model(site),
            Failure::NotTold(site),
            Failure::Unreached {
                last: site,
                shown: Site::Refused,
            },
            Failure::Storage,
        ] {
            let core = stretch::failed(&failure).to_string();
            assert_eq!(core, failure.to_string());
        }
    }
}
