//! What of a line of theirs they passed on (a forward: words someone else
//! wrote, `sessions::PASSED`) goes with the line's row of her log
//! (`segment.line` `passed`, byte offsets of the row's text), so another
//! end reads that part as passed on; and a line another end wrote that says
//! so is kept here as a line of theirs here keeps it. With this file's
//! sides (`Side`, the protocol-2 frames, the server's wiring).

use super::*;
use crate::services::agent::sessions::PassedOn;

const FORWARD: &str = "明天三点见。";

/// A site with the owner's private chat `ses_a`, the owner's Mac holding
/// her mind.
async fn with_the_mac(db: &DatabaseConnection) -> Side {
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW()); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 0, false, NOW(), NOW())"
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    mac
}

/// The row of the line `message`, its body as the site keeps it.
async fn line_body(db: &DatabaseConnection, message: &str) -> Value {
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let held: Vec<&Row> = rows.iter().filter(|row| row.kind == "segment.line").collect();
    let bodies = store::bodies(db, &root(), OWNER, PERSONAL, &held).await.unwrap();
    bodies
        .into_values()
        .find(|body| body["line"] == json!(message))
        .expect("the line's row")
}

/// A forward in a line of theirs on a chat app: its row says where in the
/// row's text it stands (the site's picture links taken out first) and
/// whom from, once every side of theirs reads it; while a side is on an
/// older core the line goes as before.
#[tokio::test]
async fn a_forward_in_their_line_goes_with_its_row() {
    use super::super::talk::{READS_PASSED, keep};
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_passed_on").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = with_the_mac(db).await;
    let said = format!("看 ![猫](/api/media/1) 这个：{FORWARD}");
    let passed = [PassedOn {
        from: "妈妈".into(),
        start: said.find(FORWARD).unwrap(),
        end: said.len(),
    }];
    let at = crate::clock::now();
    let root = root();

    // A side still on a core that would hold such a line back.
    relay::remember_side(db, OWNER, "dev_mac", READS_PASSED - 1)
        .await
        .unwrap();
    keep(db, &root, OWNER, "ses_a", 1, &said, &passed, at, "telegram")
        .await
        .unwrap()
        .expect("their line goes into her log");
    let before = line_body(db, "1").await;
    assert_eq!(before["text"], json!("看  这个：明天三点见。"));
    assert!(before.get("passed").is_none(), "{before}");

    // Every side reads it: the row says where the forward stands in its
    // own text, which has no picture link.
    relay::remember_side(db, OWNER, "dev_mac", READS_PASSED).await.unwrap();
    keep(db, &root, OWNER, "ses_a", 2, &said, &passed, at, "telegram")
        .await
        .unwrap()
        .expect("their line goes into her log");
    let body = line_body(db, "2").await;
    let text = body["text"].as_str().unwrap().to_string();
    assert_eq!(text, "看  这个：明天三点见。");
    let (start, end) = (text.find(FORWARD).unwrap(), text.len());
    assert_eq!(
        body["passed"],
        json!([{ "start": start, "end": end, "from": "妈妈" }])
    );
    assert_eq!(body["pictures"], json!(1));
    // The Mac, its link reading ABI 7, takes both lines whole.
    mac.link = relay::Session::new(READS_PASSED);
    sync(db, &mut mac, PERSONAL, super::super::now()).await;
    assert!(
        mac.payloads
            .values()
            .any(|data| says(data, "\"passed\":[") && says(data, "\"line\":\"2\""))
    );
    assert_eq!(
        mac.log(PERSONAL)
            .iter()
            .filter(|row| row.kind == "segment.line" && row.origin == NODE)
            .count(),
        2
    );
    schema.drop().await;
}

/// A line of theirs the Mac wrote that says what in it was passed on: its
/// copy in the site's conversation keeps it (`metadata.passed`), as a line
/// said here does, so the site's going over of the talk reads that part as
/// passed on.
#[tokio::test]
async fn a_line_another_end_says_was_passed_on_is_kept_so_here() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_passed_copy").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = with_the_mac(db).await;
    // A Mac whose core reads such a line, and a server it sends it to.
    mac.server_abi = 7;
    let object = "segment:dev_mac_s1";
    let then = T0 + 10 * MINUTE;
    mac.write_body(
        PERSONAL,
        object,
        "segment.open",
        Author::Owner,
        Some(json!({ "at": then / 1000, "place": "app" })),
        then,
    );
    let theirs = format!("转给你：{FORWARD}");
    let from = theirs.find(FORWARD).unwrap();
    mac.write_body(
        PERSONAL,
        object,
        "segment.line",
        Author::Owner,
        Some(json!({
            "at": (then + MINUTE) / 1000,
            "text": theirs,
            "line": "m1",
            "passed": [{ "start": from, "end": theirs.len(), "from": "妈妈" }],
        })),
        then + MINUTE,
    );
    sync(db, &mut mac, PERSONAL, then + 2 * MINUTE).await;
    let copy = db
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT content, metadata FROM agent_messages \
             WHERE origin = 'dev_mac' AND role = 'user'",
            [],
        ))
        .await
        .unwrap()
        .expect("the Mac's line is copied here");
    assert_eq!(copy.try_get::<String>("", "content").unwrap(), theirs);
    let metadata: Value = copy.try_get("", "metadata").unwrap();
    assert_eq!(
        metadata["passed"],
        json!([{ "start": from, "end": theirs.len(), "from": "妈妈" }])
    );
    schema.drop().await;
}
