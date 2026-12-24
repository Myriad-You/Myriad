//! Her log on the server, against a real database
//! (`MYRIAD_MEDIA_TEST_DATABASE_URL`; skipped without one).
//!
//! Two host cores are simulated in memory with the same log rules the
//! native app links (`myriad_persona_log`, and `myriad_nodes::wire` for
//! what they send): they write, swap vectors with the server over
//! protocol-2 frames (each one checked against the contract on the way in
//! and out), and must fold to the same her. The lease cases of the shared
//! conformance files run through the server's wiring.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use myriad_nodes::wire::{self, SendInput};
use myriad_persona_log::{
    AdmitInput, Core, Entry, FoldInput, Grant, Holder, MergeInput, Row, Vector, admit, fold, merge,
    row::{Author, LOG_VERSION, Payload, Replicate},
    vector,
};
use myriad_persona_sync::{Rev, canonical::canonical_bytes};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::{Value, json};

use super::{
    NODE, Owner, Settings,
    keys::test_root::TestRoot,
    lease, lend, relay,
    relay::{Outgoing, To},
    store,
    test_partner::PARTNER,
};

/// What a side lacks, a page at a time (`log.pages`): with this file's sides.
#[path = "page_tests.rs"]
mod page_tests;

/// Her temporary host's deputies: kept, given, renewed and withdrawn.
#[path = "deputy_tests.rs"]
mod deputy_tests;

/// Whose word it is taken for that a record of hers is gone.
#[path = "gone_tests.rs"]
mod gone_tests;

/// Kept payloads opened together: what one at a time gave.
#[path = "bodies_tests.rs"]
mod bodies_tests;

/// What the server holds of an audience, counted by the database: what the
/// rows say, and when a side lacks none of it.
#[path = "holdings_tests.rs"]
mod holdings_tests;

/// An end offline while the site forgot brings none of it back (P11).
#[path = "offline_forget_tests.rs"]
mod offline_forget_tests;

/// What of a line of theirs they passed on goes with its row, both ways.
#[path = "passed_tests.rs"]
mod passed_tests;
/// Her words in a line forgotten here go from her log wherever she said
/// them: a group's audience, someone else's private talk.
#[path = "said_forget_tests.rs"]
mod said_forget_tests;

const OWNER: i32 = 41;
/// The partner's private talk: `personal:<partner id>` ([`PARTNER`]).
const PERSONAL: &str = "personal:partner_019b76daa80000112233445566778899";
/// Someone else's private talk with her: kept on the server only.
const OTHER: &str = "personal:99";
const OWN: &str = "own:";
const GROUP: &str = "group:telegram:-100";
/// A fixed time, microseconds.
const T0: i64 = 1_761_200_000_000_000;
const MINUTE: i64 = 60_000_000;

fn root() -> TestRoot {
    TestRoot([9; 32])
}

/// What a side writes as a row's body: the shape its kind has in the core
/// (a node's created row and span, a memory, a mood), or, for a kind with
/// none, the text as it is.
fn body_of(kind: &str, audience: &str, object: &str, text: &str, at: i64) -> Value {
    let at = at / 1000;
    match kind {
        "node.created" => json!({
            "key": format!("minted:{}", object.trim_start_matches("node:")),
            "kind": "task",
            "name": text,
            "saidBy": ["her"],
            "sync": "shared",
            "version": 1,
        }),
        "node.span" => json!({
            "audience": audience,
            "saidBy": ["her"],
            "sync": "shared",
            "text": text,
            "version": 1,
        }),
        "memory.write" => json!({ "at": at, "kind": "fact", "text": text }),
        "affect.change" => json!({
            "at": at, "valence": 60, "arousal": 40, "band": "calm", "cause": text,
        }),
        _ => json!(text),
    }
}

/// Whether `data`, a body's bytes, says `text`.
fn says(data: &[u8], text: &str) -> bool {
    String::from_utf8_lossy(data).contains(text)
}

fn on() -> Settings {
    Settings {
        enabled: true,
        ..Settings::default()
    }
}

async fn schema(prefix: &str) -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared(&format!(
            "INSERT INTO users (id, username) VALUES ({OWNER}, 'owner')"
        ))
        .await
        .unwrap();
    store::start(&schema.db, OWNER).await.unwrap();
    super::test_partner::give(&schema.db, OWNER, PARTNER).await;
    assert_eq!(owner(&schema.db).await.personal(), PERSONAL);
    Some(schema)
}

async fn owner(db: &DatabaseConnection) -> Owner {
    super::owner(db, OWNER).await.unwrap()
}

/// The partner's computers, as the server sees one.
fn pc() -> Holder {
    Holder {
        core: Core::Pc,
        owner: PARTNER.to_string(),
    }
}

/// One host core in memory: a log per audience, its ledger, its payloads,
/// its clock and counts.
struct Side {
    id: String,
    /// The account it is of, and the partner id it goes by.
    user: i32,
    partner: String,
    logs: BTreeMap<String, Vec<Row>>,
    ledger: Vec<Entry>,
    payloads: BTreeMap<String, Vec<u8>>,
    clock: Option<Rev>,
    counts: BTreeMap<String, u64>,
    written: u64,
    seq: u64,
    epoch: Option<u64>,
    /// This side's clock, microseconds.
    now: i64,
    /// Its link session with the server, as the server keeps it.
    link: relay::Session,
    /// The server's core ABI as this side sends to it.
    server_abi: u32,
}

impl Side {
    fn new(id: &str) -> Self {
        Self::of(id, OWNER, PARTNER)
    }

    /// A computer of another account.
    fn of(id: &str, user: i32, partner: &str) -> Self {
        Self {
            id: id.to_string(),
            user,
            partner: partner.to_string(),
            logs: BTreeMap::new(),
            ledger: Vec::new(),
            payloads: BTreeMap::new(),
            clock: None,
            counts: BTreeMap::new(),
            written: 0,
            seq: 0,
            epoch: None,
            now: T0,
            // A computer whose core reads every row (its hello lists log8).
            link: relay::Session::new(relay::peer_abi(&["log8".to_string()])),
            server_abi: 8,
        }
    }

    fn log(&self, audience: &str) -> Vec<Row> {
        self.logs.get(audience).cloned().unwrap_or_default()
    }

    /// This computer as a side of her log.
    fn pc(&self) -> Holder {
        Holder {
            core: Core::Pc,
            owner: self.partner.clone(),
        }
    }

    /// Writes one shared row: hers (with the epoch it holds) or the owner's.
    fn write(
        &mut self,
        audience: &str,
        object: &str,
        kind: &str,
        author: Author,
        payload: Option<&str>,
        now: i64,
    ) -> Row {
        let body = payload.map(|text| body_of(kind, audience, object, text, now));
        self.write_body(audience, object, kind, author, body, now)
    }

    /// [`Side::write`] with the body as given.
    fn write_body(
        &mut self,
        audience: &str,
        object: &str,
        kind: &str,
        author: Author,
        body: Option<Value>,
        now: i64,
    ) -> Row {
        self.now = self.now.max(now);
        let hlc = myriad_persona_log::clock::next(self.clock.as_ref(), now, 0, &self.id).unwrap();
        self.clock = Some(hlc.clone());
        self.written += 1;
        let count = self.counts.entry(audience.to_string()).or_default();
        *count += 1;
        let id = format!("{}_{}", self.id, self.written);
        let payload = body.map(|body| {
            let reference = format!("blob:{id}");
            self.payloads
                .insert(reference.clone(), canonical_bytes(&body));
            Payload {
                reference,
                key: None,
            }
        });
        let row = Row {
            version: LOG_VERSION,
            id,
            origin: self.id.clone(),
            author,
            epoch: (author == Author::Her).then(|| self.epoch.expect("holds the lease")),
            dseq: Some(*count),
            hlc,
            audience: audience.to_string(),
            subject: None,
            object: object.to_string(),
            kind: kind.to_string(),
            payload,
            replicate: Replicate::Shared,
            forgotten: false,
            to: None,
            takes: Vec::new(),
        };
        row.check().unwrap();
        // Its own rows go through the same merge as anyone's.
        self.merge(audience, vec![row.clone()]);
        row
    }

    fn merge(&mut self, audience: &str, incoming: Vec<Row>) {
        // Her mind writes rows of audiences no computer keeps (a group's,
        // someone else's talk) only to send them back to the server; this
        // stand-in keeps them in memory to send, as the server would.
        let holder = if self.pc().holds(audience) {
            self.pc()
        } else {
            Holder {
                core: Core::Server,
                owner: self.partner.clone(),
            }
        };
        // The audience of every object it holds rows of, as a host gives
        // it: an object never changes audience.
        let known: BTreeMap<String, String> = self
            .logs
            .iter()
            .flat_map(|(audience, rows)| {
                rows.iter()
                    .map(move |row| (row.object.clone(), audience.clone()))
            })
            .collect();
        let admitted = admit(AdmitInput {
            rows: incoming,
            now: self.now,
            known,
            members: BTreeMap::new(),
            ledger: Some(self.ledger.clone()),
            epochs: BTreeMap::new(),
            holder: holder.clone(),
            peer: self.partner.clone(),
        })
        .unwrap();
        assert!(admitted.clock_ahead.is_none());
        // A row refused for good is taken as its place; none other is
        // refused here.
        assert!(
            admitted.refused.iter().all(|refused| admitted
                .accepted
                .iter()
                .any(|row| row.id == refused.id)),
            "{:?}",
            admitted.refused
        );
        self.ledger = admitted.ledger;
        for row in &admitted.accepted {
            self.clock = Some(
                myriad_persona_log::clock::observe(
                    self.clock.as_ref(),
                    &row.hlc,
                    self.now,
                    0,
                    &self.id,
                )
                .unwrap(),
            );
        }
        let merged = merge(MergeInput {
            log: self.log(audience),
            incoming: admitted.accepted,
            ledger: self.ledger.clone(),
            holder: Some(holder),
        })
        .unwrap();
        assert!(merged.conflicts.is_empty(), "{:?}", merged.conflicts);
        for row in merged.log.iter().filter(|row| row.forgotten) {
            if let Some(payload) = &row.payload {
                self.payloads.remove(&payload.reference);
            }
        }
        for id in &merged.stubbed {
            self.payloads.remove(&format!("blob:{id}"));
        }
        self.logs.insert(audience.to_string(), merged.log);
    }

    fn frame(&mut self, t: &str, id: Option<&str>, body: Value) -> Value {
        self.seq += 1;
        let mut frame = json!({ "v": 1, "t": t, "seq": self.seq, "ack": 0, "at": 1, "body": body });
        if let Some(id) = id {
            frame["id"] = json!(id);
        }
        frame
    }

    fn vector(&mut self, audience: &str) -> Value {
        let holdings = vector::holdings(&self.log(audience)).unwrap();
        let mut body = json!({ "audience": audience, "vector": holdings.vector });
        if !holdings.beyond.is_empty() {
            body["beyond"] = json!(holdings.beyond);
        }
        self.frame("log.vector", None, body)
    }

    /// This side's bodies of `rows`, by row id, as read.
    fn bodies(&self, rows: &[Row]) -> BTreeMap<String, Value> {
        rows.iter()
            .filter_map(|row| {
                let data = self.payloads.get(&row.payload.as_ref()?.reference)?;
                Some((row.id.clone(), serde_json::from_slice(data).ok()?))
            })
            .collect()
    }

    /// `log.rows` frames for the server, as a PC sends them
    /// (`nodes.wire_send` with the server as the other side): what of
    /// `audience` it lacks past `theirs`, then the rows it asks again for.
    fn send(&mut self, audience: &str, theirs: &Vector, ask: Vec<String>) -> Vec<Value> {
        let rows = self.log(audience);
        let sent = wire::send(SendInput {
            audience: audience.to_string(),
            bodies: self.bodies(&rows),
            rows,
            theirs: theirs.clone(),
            ask,
            beyond: BTreeMap::new(),
            page: None,
            holder: Holder {
                core: Core::Server,
                owner: self.partner.clone(),
            },
            here: self.partner.clone(),
            peer_abi: self.server_abi,
            ledger: self.ledger.clone(),
            elsewhere: Vec::new(),
        })
        .unwrap();
        sent.batches
            .into_iter()
            .map(|batch| {
                let id = format!("batch_{}", self.seq + 1);
                self.frame("log.rows", Some(&id), serde_json::to_value(batch).unwrap())
            })
            .collect()
    }

    /// `rows`, and no others, in one `log.rows` frame.
    fn rows_frame(&mut self, audience: &str, rows: Vec<Row>) -> Value {
        let mut batch = wire::Batch {
            audience: audience.to_string(),
            rows: Vec::new(),
            payloads: Vec::new(),
            withheld: Vec::new(),
            more: None,
        };
        for row in rows {
            let carried = row
                .payload
                .as_ref()
                .filter(|_| !row.forgotten)
                .and_then(|payload| {
                    self.payloads
                        .get(&payload.reference)
                        .map(|data| wire::Carried {
                            reference: payload.reference.clone(),
                            data: BASE64.encode(data),
                        })
                });
            batch.payloads.extend(carried);
            batch.rows.push(row);
        }
        let id = format!("batch_{}", self.seq + 1);
        self.frame("log.rows", Some(&id), serde_json::to_value(batch).unwrap())
    }

    /// Takes one frame from the server; the frames it sends back.
    fn take(&mut self, frame: &Value) -> Vec<Value> {
        let body = &frame["body"];
        match frame["t"].as_str().unwrap() {
            "log.rows" => {
                let audience = body["audience"].as_str().unwrap().to_string();
                let rows: Vec<Row> = serde_json::from_value(body["rows"].clone()).unwrap();
                for payload in body["payloads"].as_array().into_iter().flatten() {
                    self.payloads.insert(
                        payload["ref"].as_str().unwrap().to_string(),
                        BASE64.decode(payload["data"].as_str().unwrap()).unwrap(),
                    );
                }
                self.merge(&audience, rows);
                // Its page held, it asks for the next (`log.pages`).
                match body.get("more").and_then(Value::as_str) {
                    Some(page) => {
                        let mut next = self.vector(&audience);
                        next["body"]["after"] = json!(page);
                        vec![next]
                    }
                    None => Vec::new(),
                }
            }
            "log.vector" => {
                let audience = body["audience"].as_str().unwrap().to_string();
                let theirs: Vector = serde_json::from_value(body["vector"].clone()).unwrap();
                let ask: Vec<String> =
                    serde_json::from_value(body.get("ask").cloned().unwrap_or(json!([]))).unwrap();
                self.send(&audience, &theirs, ask)
            }
            "lease.grant" => {
                let grant: Grant = serde_json::from_value(body["grant"].clone()).unwrap();
                if grant.held_by(&self.id) {
                    self.epoch = Some(grant.epoch);
                }
                Vec::new()
            }
            "lease.epoch" => {
                if body["holder"] != json!(self.id) {
                    self.epoch = None;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn fold(&self, audience: &str, leases: &[Grant]) -> Vec<u8> {
        let folded = fold(FoldInput {
            rows: self.log(audience),
            leases: leases.to_vec(),
            deputies: Vec::new(),
            ledger: self.ledger.clone(),
        })
        .unwrap();
        canonical_bytes(&serde_json::to_value(folded).unwrap())
    }
}

/// Everything the server sends: checked against the contract, read back.
fn delivered(out: &Outgoing) -> Value {
    let text = relay::encode(out, 1, 0, T0 / 1000).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// Sends `frames` from `side` until neither has more to say. Frames to
/// another device are not delivered here; their count is returned.
async fn exchange(
    db: &DatabaseConnection,
    side: &mut Side,
    mut inbox: Vec<Value>,
    now: i64,
) -> Vec<Outgoing> {
    let root = root();
    let mut elsewhere = Vec::new();
    for _ in 0..16 {
        if inbox.is_empty() {
            return elsewhere;
        }
        let mut next = Vec::new();
        for frame in inbox.drain(..) {
            let device = side.id.clone();
            let outs = relay::take(
                db,
                &root,
                &on(),
                side.user,
                &device,
                Core::Pc,
                &mut side.link,
                &frame,
                now,
            )
            .await
            .unwrap();
            for out in outs {
                let for_it = match &out.to {
                    To::Sender | To::Everyone => true,
                    To::Device(id) => *id == side.id,
                    To::Hosts => false,
                };
                if for_it {
                    next.extend(side.take(&delivered(&out)));
                } else {
                    elsewhere.push(out);
                }
            }
        }
        inbox = next;
    }
    panic!("the exchange did not settle");
}

async fn sync(db: &DatabaseConnection, side: &mut Side, audience: &str, now: i64) {
    side.now = side.now.max(now);
    let vector = side.vector(audience);
    exchange(db, side, vec![vector], now).await;
}

async fn server_fold(db: &DatabaseConnection, audience: &str, leases: &[Grant]) -> Vec<u8> {
    let folded = fold(FoldInput {
        rows: store::rows(db, OWNER, audience).await.unwrap(),
        leases: leases.to_vec(),
        deputies: Vec::new(),
        ledger: store::ledger(db, OWNER, audience).await.unwrap(),
    })
    .unwrap();
    canonical_bytes(&serde_json::to_value(folded).unwrap())
}

async fn count(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(sea_orm::Statement::from_string(
        sea_orm::DatabaseBackend::Postgres,
        sql.to_string(),
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get_by_index::<i64>(0)
    .unwrap()
}

/// Two host cores, one of them her mind, push and pull through the server,
/// one forgets while the other writes offline; afterwards both and the
/// server fold every audience to the same bytes, and what was forgotten is
/// gone everywhere, its key on the server too.
#[tokio::test]
async fn two_devices_fold_the_same_after_pushing_and_pulling_through_the_server() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_two").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let mut win = Side::new("dev_win");

    // The Mac asks for her mind (the owner talks to it there): the server
    // holds her and hands her over.
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert_eq!(
        mac.epoch,
        Some(2),
        "first grant was the server's, then the Mac's"
    );

    mac.write(
        PERSONAL,
        "node:lamp",
        "node.created",
        Author::Her,
        Some("a lamp"),
        T0,
    );
    mac.write(
        PERSONAL,
        "node:lamp",
        "node.span",
        Author::Her,
        Some("too bright"),
        T0 + 1,
    );
    mac.write(
        PERSONAL,
        "memory:cats",
        "memory.write",
        Author::Her,
        Some("likes cats"),
        T0 + 2,
    );
    mac.write(
        OWN,
        "affect:day",
        "affect.change",
        Author::Her,
        Some("calm"),
        T0 + 3,
    );
    win.write(
        PERSONAL,
        "persona:name",
        "persona.field",
        Author::Owner,
        Some("Merope"),
        T0 + 4,
    );

    for audience in [PERSONAL, OWN] {
        sync(db, &mut mac, audience, T0 + MINUTE).await;
        sync(db, &mut win, audience, T0 + MINUTE).await;
        sync(db, &mut mac, audience, T0 + MINUTE).await;
    }
    assert_eq!(mac.log(PERSONAL).len(), 4);
    assert_eq!(win.log(PERSONAL).len(), 4);

    // The owner forgets the lamp on Windows while the Mac, offline, changes
    // its view of it once more.
    let forget = win.write(
        PERSONAL,
        "node:lamp",
        "forget",
        Author::Owner,
        None,
        T0 + 2 * MINUTE,
    );
    mac.write(
        PERSONAL,
        "node:lamp",
        "node.span",
        Author::Her,
        Some("dimmer now"),
        T0 + 2 * MINUTE,
    );
    // Windows first: the server learns the forget before the Mac's row.
    sync(db, &mut win, PERSONAL, T0 + 3 * MINUTE).await;
    sync(db, &mut mac, PERSONAL, T0 + 3 * MINUTE).await;
    sync(db, &mut win, PERSONAL, T0 + 3 * MINUTE).await;

    let leases = lease::history(db).await.unwrap();
    for audience in [PERSONAL, OWN] {
        let on_server = server_fold(db, audience, &leases).await;
        assert_eq!(
            mac.fold(audience, &leases),
            on_server,
            "{audience}: the Mac"
        );
        assert_eq!(
            win.fold(audience, &leases),
            on_server,
            "{audience}: Windows"
        );
    }
    let folded: Value = serde_json::from_slice(&server_fold(db, PERSONAL, &leases).await).unwrap();
    let lamp = folded["objects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|object| object["object"] == "node:lamp")
        .unwrap();
    assert_eq!(
        lamp,
        &json!({ "audience": PERSONAL, "object": "node:lamp", "forgotten": true })
    );
    // Every lamp row a stub on every side, its payloads gone everywhere.
    for side in [&mac, &win] {
        assert!(
            side.log(PERSONAL)
                .iter()
                .filter(|row| row.object == "node:lamp" && row.id != forget.id)
                .all(|row| row.forgotten && row.payload.is_none())
        );
        assert!(side.payloads.values().all(|data| !says(data, "too bright")));
        assert!(side.payloads.values().all(|data| !says(data, "dimmer")));
    }
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads p JOIN agent_log_rows r ON r.id = p.row_id WHERE r.object = 'node:lamp'").await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_object_keys WHERE object = 'node:lamp'"
        )
        .await,
        0,
        "the lamp's key is gone"
    );
    // What was not forgotten still reads back on the other side, byte for
    // byte as the Mac wrote it.
    let cats = |side: &Side| {
        side.payloads
            .values()
            .filter(|data| says(data, "likes cats"))
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(cats(&win).len(), 1);
    assert_eq!(cats(&win), cats(&mac));
    // A kind the core has no shape for travels as a row only: its body
    // stays with the side that wrote it.
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads p JOIN agent_log_rows r ON r.id = p.row_id WHERE r.object = 'persona:name'").await,
        0
    );
    assert!(mac.payloads.values().all(|data| !says(data, "Merope")));
    // Nothing is in the clear at rest.
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_payloads WHERE position('cats'::bytea in sealed) > 0"
        )
        .await,
        0
    );
    schema.drop().await;
}

/// A batch with a row more than five minutes ahead is refused whole, with
/// the server's time in the error, and nothing of it is kept.
#[tokio::test]
async fn a_clock_too_far_ahead_is_refused_whole_with_the_servers_time() {
    let Some(schema) = schema("her_log_ahead").await else {
        return;
    };
    let db = &schema.db;
    let mut win = Side::new("dev_win");
    let fine = win.write(
        PERSONAL,
        "persona:name",
        "persona.field",
        Author::Owner,
        Some("a"),
        T0,
    );
    let ahead = win.write(
        PERSONAL,
        "persona:mood",
        "persona.field",
        Author::Owner,
        Some("b"),
        T0 + 10 * MINUTE,
    );
    let frame = win.rows_frame(PERSONAL, vec![fine, ahead]);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut relay::Session::default(),
        &frame,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(outs.len(), 1);
    let error = delivered(&outs[0]);
    assert_eq!(error["t"], "error");
    assert_eq!(error["body"]["code"], "clock_ahead");
    assert_eq!(error["body"]["serverTime"], T0);
    assert_eq!(error["body"]["ref"], frame["seq"]);
    assert_eq!(count(db, "SELECT COUNT(*) FROM agent_log_rows").await, 0);
    schema.drop().await;
}

/// The owner forgets on the server: the payload and the object's key go at
/// once, and a side that holds nothing gets the forget before anything.
#[tokio::test]
async fn a_forget_on_the_server_deletes_the_key_and_is_answered_first() {
    let Some(schema) = schema("her_log_forget").await else {
        return;
    };
    let db = &schema.db;
    // The server stamps its forget with its own time: the sides live now.
    let t0 = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = t0;
    mac.write(
        PERSONAL,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes tea"),
        t0,
    );
    mac.write(
        PERSONAL,
        "memory:trip",
        "memory.write",
        Author::Owner,
        Some("Kyoto"),
        t0 + 1,
    );
    sync(db, &mut mac, PERSONAL, t0 + MINUTE).await;
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        2
    );

    let forget = store::forget(db, &owner(db).await, PERSONAL, "memory:trip")
        .await
        .unwrap();
    assert_eq!(forget.origin, NODE);
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_object_keys WHERE object = 'memory:trip'"
        )
        .await,
        0
    );
    assert_eq!(store::ledger(db, OWNER, PERSONAL).await.unwrap().len(), 1);

    let answered = store::send(
        db,
        &root(),
        &owner(db).await,
        PERSONAL,
        &Vector::new(),
        Vec::new(),
        &pc(),
        2,
    )
    .await
    .unwrap();
    assert_eq!(answered.batches.len(), 1);
    let batch = &answered.batches[0];
    assert_eq!(batch.rows[0].kind, "forget");
    let trip = batch
        .rows
        .iter()
        .find(|row| row.object == "memory:trip" && row.kind != "forget")
        .unwrap();
    assert!(trip.forgotten && trip.payload.is_none());
    let tea = batch
        .rows
        .iter()
        .find(|row| row.object == "memory:tea")
        .unwrap();
    let carried = batch
        .payloads
        .iter()
        .find(|one| one.reference == tea.payload.as_ref().unwrap().reference)
        .unwrap();
    assert!(says(&BASE64.decode(&carried.data).unwrap(), "likes tea"));
    assert!(batch.withheld.is_empty(), "{:?}", batch.withheld);

    // The Mac gets the forget and loses the trip too.
    sync(db, &mut mac, PERSONAL, t0 + 2 * MINUTE).await;
    assert!(mac.payloads.values().all(|data| !says(data, "Kyoto")));
    let leases = lease::history(db).await.unwrap();
    assert_eq!(
        mac.fold(PERSONAL, &leases),
        server_fold(db, PERSONAL, &leases).await
    );
    schema.drop().await;
}

/// A group's log is the server's: no computer gets its rows, not even the
/// one her mind is on (what a group says reaches her mind as `group.lend`),
/// and only her mind may add to it.
#[tokio::test]
async fn a_groups_rows_go_to_no_computer_and_come_back_only_from_her_mind() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_group").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let mut win = Side::new("dev_win");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some());

    // Her mind on the Mac writes in the group: kept on the server.
    mac.write(
        GROUP,
        "case:loud",
        "case.verdict",
        Author::Her,
        Some("too loud"),
        T0,
    );
    let vector = mac.vector(GROUP);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut relay::Session::default(),
        &vector,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    let frame = mac.rows_frame(GROUP, mac.log(GROUP));
    exchange(db, &mut mac, vec![frame], T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, GROUP).await.unwrap().len(), 1);

    // Windows is not her mind: neither its vector nor its rows are taken.
    let vector = win.vector(GROUP);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut relay::Session::default(),
        &vector,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    let row = win.write(
        GROUP,
        "case:quiet",
        "case.verdict",
        Author::Owner,
        Some("x"),
        T0,
    );
    let frame = win.rows_frame(GROUP, vec![row]);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut relay::Session::default(),
        &frame,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    assert_eq!(store::rows(db, OWNER, GROUP).await.unwrap().len(), 1);
    // A change in a group is not announced to the other host cores.
    mac.write(
        GROUP,
        "case:loud",
        "case.outcome",
        Author::Her,
        None,
        T0 + 2,
    );
    let frame = mac.rows_frame(GROUP, mac.log(GROUP));
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut relay::Session::default(),
        &frame,
        T0 + MINUTE,
    )
    .await
    .unwrap();
    assert!(outs.iter().all(|out| out.to == To::Sender));

    // Counts are per audience: the Mac's group rows take no place in its
    // private count, so Windows, which never gets the group, holds all of
    // the Mac's private rows without a gap.
    mac.write(
        PERSONAL,
        "node:lamp",
        "node.created",
        Author::Her,
        Some("a lamp"),
        T0 + 3,
    );
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    sync(db, &mut win, PERSONAL, T0 + MINUTE).await;
    let held = vector::holdings(&win.log(PERSONAL)).unwrap();
    assert_eq!(held.vector.get("dev_mac"), Some(&1));
    assert!(held.beyond.is_empty(), "{:?}", held.beyond);
    // Giving her up, the Mac says its last count in each audience it wrote
    // in; the grant keeps them as they were.
    let through = json!({ PERSONAL: 1, GROUP: 2 });
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_1"),
        json!({ "epoch": mac.epoch, "through": through }),
    );
    exchange(db, &mut mac, vec![yielded], T0 + 2 * MINUTE).await;
    let standing = lease::standing(db).await.unwrap().unwrap();
    assert_eq!(
        (standing.holder.as_deref(), standing.how),
        (Some(NODE), myriad_persona_log::How::Handover)
    );
    assert_eq!(json!(standing.through), through);
    // A count for the whole side, not per audience, is not a yield.
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0 + 3 * MINUTE).await;
    let old = mac.frame(
        "lease.yield",
        Some("yield_2"),
        json!({ "epoch": mac.epoch, "through": 3 }),
    );
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut relay::Session::default(),
        &old,
        T0 + 3 * MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "bad_frame");
    schema.drop().await;
}

/// What a group or a private chat says is lent only to the PC her mind is
/// on, and only once its link syncs her (`lend::open`): until then the site
/// holds it as before. A say for a place never lent is answered
/// with its code and nothing is sent; one from a device her mind is not on
/// is refused by the contract.
#[tokio::test]
async fn chats_are_lent_only_to_her_mind_on_a_pc_whose_link_speaks_protocol_two() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_lend").await else {
        return;
    };
    let db = &schema.db;
    // Her mind is on the server: nothing to lend to.
    assert_eq!(lend::mind_on_a_pc_if(db, true).await, None);
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some());
    // The Mac holds her, but its link does not speak protocol 2.
    assert_eq!(lend::mind_on_a_pc_if(db, true).await, None);
    let (send, _lent) = tokio::sync::mpsc::unbounded_channel();
    let link = lend::open("dev_mac", send);
    assert_eq!(
        lend::mind_on_a_pc_if(db, true).await.as_deref(),
        Some("dev_mac")
    );
    // Her log off on the server: closed.
    assert_eq!(lend::mind_on_a_pc_if(db, false).await, None);

    let say = mac.frame(
        "group.say",
        Some("gsay_1"),
        json!({ "group": GROUP, "text": "嗯" }),
    );
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut relay::Session::default(),
        &say,
        T0,
    )
    .await
    .unwrap();
    let said = delivered(&outs[0]);
    assert_eq!(said["t"], "group.said");
    assert_eq!(
        said["body"],
        json!({ "sayId": "gsay_1", "sent": false, "code": "group_unknown" })
    );
    let mut win = Side::new("dev_win");
    let say = win.frame(
        "group.say",
        Some("gsay_2"),
        json!({ "group": GROUP, "text": "嗯" }),
    );
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut relay::Session::default(),
        &say,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "bad_frame");
    lend::close("dev_mac", link);
    assert_eq!(lend::mind_on_a_pc_if(db, true).await, None);
    schema.drop().await;
}

/// Off, nothing answers; the owner not having turned it on is the same.
#[tokio::test]
async fn while_off_no_frame_is_taken() {
    let Some(schema) = schema("her_log_off").await else {
        return;
    };
    let db = &schema.db;
    let mut win = Side::new("dev_win");
    let vector = win.vector(PERSONAL);
    let off = Settings::default();
    assert!(matches!(
        relay::take(
            db,
            &root(),
            &off,
            OWNER,
            "dev_win",
            Core::Pc,
            &mut relay::Session::default(),
            &vector,
            T0
        )
        .await,
        Err(super::Error::Off)
    ));
    store::stop(db, OWNER).await.unwrap();
    assert!(matches!(
        relay::take(
            db,
            &root(),
            &on(),
            OWNER,
            "dev_win",
            Core::Pc,
            &mut relay::Session::default(),
            &vector,
            T0
        )
        .await,
        Err(super::Error::Off)
    ));
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_lease_grants").await,
        0
    );
    schema.drop().await;
}

/// What the partner says to her in private goes into her log as their own
/// lines (D6), with her mind wherever it is: one segment a conversation,
/// opened before its first line, each line with its message's id and the
/// site's pictures counted out of it. A group's talk, Work and an empty line
/// are not written. The Mac her mind is on takes them as the owner's.
#[tokio::test]
async fn the_partners_private_lines_are_theirs_in_her_log_wherever_her_mind_is() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_partner_lines").await else {
        return;
    };
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 0, false, NOW(), NOW()), \
         ('ses_g', {OWNER}, 'g', '{{\"mode\":\"chat\",\"venue\":\"telegram:-100\"}}', 0, false, NOW(), NOW()), \
         ('ses_w', {OWNER}, 'w', '{{\"mode\":\"work\"}}', 0, false, NOW(), NOW())"
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");

    let at = crate::clock::now();
    let root = root();
    let keep = |session: &'static str, message: i32, text: &'static str| {
        super::talk::keep(db, &root, OWNER, session, message, text, &[], at, "web")
    };
    assert!(
        keep("ses_a", 1, "早 ![猫](/api/media/1)")
            .await
            .unwrap()
            .is_some()
    );
    assert!(keep("ses_a", 2, "在吗").await.unwrap().is_some());
    for (session, message, text) in [
        ("ses_a", 3, "   "),
        ("ses_g", 4, "群里的话"),
        ("ses_w", 5, "办事"),
        ("ses_none", 6, "没有这场"),
    ] {
        assert!(
            keep(session, message, text).await.unwrap().is_none(),
            "{session}"
        );
    }
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (
                row.kind.as_str(),
                row.object.as_str(),
                row.author,
                row.epoch
            ))
            .collect::<Vec<_>>(),
        vec![
            ("segment.open", "segment:site_ses_a", Author::Owner, None),
            ("segment.line", "segment:site_ses_a", Author::Owner, None),
            ("segment.line", "segment:site_ses_a", Author::Owner, None),
        ]
    );
    // The Mac her mind is on takes them as the owner's (the site writes
    // them at its own time).
    sync(db, &mut mac, PERSONAL, super::now()).await;
    let lines: Vec<&Row> = mac
        .log(PERSONAL)
        .iter()
        .filter(|row| row.kind == "segment.line" && row.origin == NODE)
        .map(|row| rows.iter().find(|kept| kept.id == row.id).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(
        mac.payloads
            .values()
            .any(|data| says(data, "\"pictures\":1")
                && says(data, "\"text\":\"早\"")
                && says(data, "\"line\":\"1\""))
    );
    assert!(
        mac.payloads
            .values()
            .all(|data| !says(data, "/api/media/1"))
    );
    schema.drop().await;
}

/// Her line said through the site for her mind on the Mac, in the
/// partner's chat on a chat app, is kept there when it is sent; her
/// `speech.said` row of that say then becomes that line's row, and no
/// second copy is made. A line marked with another device's say is not
/// taken for it.
#[tokio::test]
async fn her_line_sent_for_the_mac_is_not_copied_again() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_lent_line_bound").await else {
        return;
    };
    let db = &schema.db;
    let at = |micros: i64| format!("to_timestamp({}::double precision / 1000000)", micros);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW()); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_qq', {OWNER}, 'qq', '{{\"mode\":\"chat\"}}', 2, false, {t}, {t}); \
         INSERT INTO agent_messages (session_id, role, content, metadata, created_at) VALUES \
         ('ses_qq', 'user', '在吗', NULL, {t}), \
         ('ses_qq', 'assistant', '在呢', '{{\"lentSay\":\"dev_mac/say_9\"}}', {t}), \
         ('ses_qq', 'assistant', '别的电脑', '{{\"lentSay\":\"dev_other/say_10\"}}', {t})",
        t = at(T0 + MINUTE)
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    for (object, text, line) in [
        ("speech:say_9", "在呢", "say_9"),
        ("speech:say_10", "别的电脑", "say_10"),
    ] {
        let mut body = said(text, (T0 + MINUTE) / 1000);
        body["place"] = json!("qq");
        body["exit"] = json!("chat");
        body["line"] = json!(line);
        mac.write_body(
            PERSONAL,
            object,
            "speech.said",
            Author::Her,
            Some(body),
            T0 + 2 * MINUTE,
        );
    }
    sync(db, &mut mac, PERSONAL, T0 + 3 * MINUTE).await;

    let lines = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT content, log_row FROM agent_messages WHERE session_id = 'ses_qq' \
             AND role = 'assistant' ORDER BY content",
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            (
                row.try_get::<String>("", "content").unwrap(),
                row.try_get::<Option<String>>("", "log_row")
                    .unwrap()
                    .is_some(),
            )
        })
        .collect::<Vec<_>>();
    // The Mac's own line is bound, not copied; the other device's mark is
    // not this row's, so that say's row is copied as any line said there.
    assert_eq!(
        lines,
        vec![
            ("别的电脑".to_string(), false),
            ("别的电脑".to_string(), true),
            ("在呢".to_string(), true),
        ]
    );
    assert_eq!(super::talk::fold(db, &root(), OWNER).await.unwrap(), 0);
    schema.drop().await;
}

/// What the partner and she said in private on the Mac shows in the site's
/// conversations as copies (D6-e): a segment goes on with the conversation
/// last talked in within six hours before it, or opens a new one, and her
/// line goes where the talk was; each copy is at its row's time, says where
/// it was said and how many pictures came, and is copied once. Copies are
/// never written to the log again, and go when their row is forgotten.
#[tokio::test]
async fn lines_said_on_the_mac_show_in_the_sites_conversations() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_partner_copies").await else {
        return;
    };
    let db = &schema.db;
    let at = |micros: i64| format!("to_timestamp({}::double precision / 1000000)", micros);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW()); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 1, false, {t}, {t}); \
         INSERT INTO agent_messages (session_id, role, content, created_at) \
         VALUES ('ses_a', 'user', '早', {t})",
        t = at(T0 - 60 * MINUTE)
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");

    let later = T0 + 7 * 60 * MINUTE;
    for (object, start, line) in [
        ("segment:dev_mac_s1", T0 + MINUTE, "在 Mac 上说的"),
        ("segment:dev_mac_s2", later, "隔了很久"),
    ] {
        let open = json!({ "at": start / 1000, "place": "app" });
        mac.write_body(
            PERSONAL,
            object,
            "segment.open",
            Author::Owner,
            Some(open),
            start,
        );
        let body =
            json!({ "at": (start + MINUTE) / 1000, "text": line, "line": "m1", "pictures": 2 });
        mac.write_body(
            PERSONAL,
            object,
            "segment.line",
            Author::Owner,
            Some(body),
            start + MINUTE,
        );
        let reply = said(&format!("回：{line}"), (start + 2 * MINUTE) / 1000);
        mac.write_body(
            PERSONAL,
            &format!("speech:{object}"),
            "speech.said",
            Author::Her,
            Some(reply),
            start + 2 * MINUTE,
        );
    }
    sync(db, &mut mac, PERSONAL, later + 3 * MINUTE).await;

    let messages = |session: &'static str| async move {
        db.query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT role, content, origin, metadata, created_at FROM agent_messages \
             WHERE session_id = $1 ORDER BY created_at, id",
            [session.into()],
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            let metadata: Option<Value> = row.try_get("", "metadata").unwrap();
            (
                row.try_get::<String>("", "role").unwrap(),
                row.try_get::<String>("", "content").unwrap(),
                row.try_get::<Option<String>>("", "origin").unwrap(),
                metadata.unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>()
    };
    let first = messages("ses_a").await;
    assert_eq!(
        first
            .iter()
            .map(|(role, content, origin, _)| (role.as_str(), content.as_str(), origin.as_deref()))
            .collect::<Vec<_>>(),
        vec![
            ("user", "早", None),
            ("user", "在 Mac 上说的", Some("dev_mac")),
            ("assistant", "回：在 Mac 上说的", Some("dev_mac")),
        ]
    );
    assert_eq!(
        first[1].3,
        json!({ "said": { "on": "dev_mac", "name": "Mac", "place": "app" }, "pictures": 2 })
    );
    assert_eq!(first[2].3["said"]["place"], json!("web"));
    assert!(first[2].3.get("unprompted").is_none());
    // Seven hours on, the talk is a new conversation, her reply with it.
    let sessions = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT object, session_id FROM agent_her_segments ORDER BY object",
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String>("", "session_id").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], "ses_a");
    let second: &'static str = Box::leak(sessions[1].clone().into_boxed_str());
    assert_ne!(second, "ses_a");
    assert_eq!(
        messages(second)
            .await
            .iter()
            .map(|(role, content, _, _)| (role.as_str(), content.as_str()))
            .collect::<Vec<_>>(),
        vec![("user", "隔了很久"), ("assistant", "回：隔了很久")]
    );
    // Copied once; nothing written to the log here.
    assert_eq!(super::talk::fold(db, &root(), OWNER).await.unwrap(), 0);
    sync(db, &mut mac, PERSONAL, later + 4 * MINUTE).await;
    assert_eq!(messages("ses_a").await.len(), 3);
    assert!(
        store::rows(db, OWNER, PERSONAL)
            .await
            .unwrap()
            .iter()
            .all(|row| row.origin != NODE)
    );
    // Forgotten, its copy goes.
    let line = store::rows(db, OWNER, PERSONAL)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.kind == "segment.line" && row.object == "segment:dev_mac_s1")
        .unwrap();
    store::forget(db, &owner(db).await, PERSONAL, &format!("row:{}", line.id))
        .await
        .unwrap();
    super::talk::fold(db, &root(), OWNER).await.unwrap();
    assert_eq!(
        messages("ses_a")
            .await
            .iter()
            .map(|(_, content, _, _)| content.as_str())
            .collect::<Vec<_>>(),
        vec!["早", "回：在 Mac 上说的"]
    );
    schema.drop().await;
}

/// Her answer from the Mac that fails to go as it lands does not stop what
/// else came from the Mac being copied.
#[tokio::test]
async fn a_late_answer_that_fails_to_go_does_not_stop_the_fold() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_answer_late_fails").await else {
        return;
    };
    let db = &schema.db;
    let at = |micros: i64| format!("to_timestamp({}::double precision / 1000000)", micros);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW()); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 1, false, {t}, {t}); \
         INSERT INTO agent_messages (id, session_id, role, content, created_at) \
         VALUES (911, 'ses_a', 'user', '我上个月确诊了糖尿病', {t})",
        t = at(T0 + MINUTE)
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    crate::services::agent::memory::manage::forget_line(db, OWNER, "ses_a", 911)
        .await
        .unwrap()
        .expect("the line was there");
    db.execute_unprepared(
        "CREATE FUNCTION refuse_answer() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'not now'; END $$; \
         CREATE TRIGGER refuse_answer BEFORE DELETE ON agent_messages \
           FOR EACH ROW WHEN (OLD.role = 'assistant') EXECUTE FUNCTION refuse_answer();",
    )
    .await
    .unwrap();
    let reply = said("那你记得每天按时吃药", (T0 + 2 * MINUTE) / 1000);
    mac.write_body(
        PERSONAL,
        "speech:dev_mac_late",
        "speech.said",
        Author::Her,
        Some(reply),
        T0 + 2 * MINUTE,
    );
    let open = json!({ "at": (T0 + 3 * MINUTE) / 1000, "place": "app" });
    mac.write_body(
        PERSONAL,
        "segment:dev_mac_s9",
        "segment.open",
        Author::Owner,
        Some(open),
        T0 + 3 * MINUTE,
    );
    let body = json!({ "at": (T0 + 4 * MINUTE) / 1000, "text": "今天天气不错", "line": "m9" });
    mac.write_body(
        PERSONAL,
        "segment:dev_mac_s9",
        "segment.line",
        Author::Owner,
        Some(body),
        T0 + 4 * MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + 5 * MINUTE).await;
    let later = db
        .query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT m.id FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
             WHERE s.user_id = $1 AND m.content = '今天天气不错'",
            [OWNER.into()],
        ))
        .await
        .unwrap();
    assert_eq!(later.len(), 1, "the later line is copied");
    schema.drop().await;
}

/// Her answer said on the Mac to a line of the site's that was forgotten
/// before the answer came: it goes as it lands, here and in her log.
#[tokio::test]
async fn her_answer_from_the_mac_to_a_line_forgotten_here_goes_as_it_lands() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_answer_late").await else {
        return;
    };
    let db = &schema.db;
    let at = |micros: i64| format!("to_timestamp({}::double precision / 1000000)", micros);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW()); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 1, false, {t}, {t}); \
         INSERT INTO agent_messages (id, session_id, role, content, created_at) \
         VALUES (911, 'ses_a', 'user', '我上个月确诊了糖尿病', {t})",
        t = at(T0 + MINUTE)
    ))
    .await
    .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    crate::services::agent::memory::manage::forget_line(db, OWNER, "ses_a", 911)
        .await
        .unwrap()
        .expect("the line was there");
    let reply = said("那你记得每天按时吃药", (T0 + 2 * MINUTE) / 1000);
    mac.write_body(
        PERSONAL,
        "speech:dev_mac_late",
        "speech.said",
        Author::Her,
        Some(reply),
        T0 + 2 * MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + 3 * MINUTE).await;
    let left = db
        .query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT m.content FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
             WHERE s.user_id = $1",
            [OWNER.into()],
        ))
        .await
        .unwrap();
    assert!(left.is_empty(), "{} lines left", left.len());
    schema.drop().await;
}

/// Forgetting a line of the owner's private talk is forgetting it on every
/// end (D6-g): a line forgotten here is a forget of its row in her log (the
/// partner's by the row it was written as, hers by what she said), and it
/// goes with the memories that quote it; a row forgotten anywhere takes its
/// line here with what it taught her.
#[tokio::test]
async fn forgetting_a_line_forgets_it_on_every_end_with_what_it_taught_her() {
    let Some(schema) = schema("her_log_forget_line").await else {
        return;
    };
    let db = &schema.db;
    let memory = |id: &str, evidence: &str| {
        format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
             venue, audience, concepts, valid_from, created_at, updated_at) VALUES \
             ('{id}', {OWNER}, 'fact', '{evidence}', '{evidence}', 'user', 'chat', 'private', \
              '[{OWNER}]', '[]', NOW(), NOW() + interval '1 minute', NOW())"
        )
    };
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 3, false, NOW(), NOW()); \
         INSERT INTO agent_messages (id, session_id, role, content, created_at) VALUES \
         (901, 'ses_a', 'user', '我养了一只猫叫团子', NOW()), \
         (902, 'ses_a', 'assistant', '团子好可爱', NOW() + interval '1 second'), \
         (903, 'ses_a', 'user', '下周去看海', NOW() + interval '2 seconds'); \
         {}; {}; {}",
        memory("m_cat", "养了一只猫叫团子"),
        memory("m_sea", "下周去看海"),
        memory("m_rain", "喜欢雨天"),
    ))
    .await
    .unwrap();
    let at = crate::clock::now();
    let root = root();
    let mut rows = Vec::new();
    for (message, text) in [(901, "我养了一只猫叫团子"), (903, "下周去看海")] {
        let row = super::talk::keep(db, &root, OWNER, "ses_a", message, text, &[], at, "web")
            .await
            .unwrap()
            .unwrap();
        rows.push(row);
    }
    // Her line, as the site's ledger of what she said keeps it.
    let owner = owner(db).await;
    let hers = store::write_owners(
        db,
        &root,
        &owner,
        PERSONAL,
        None,
        "speech:sd1",
        "speech.said",
        &said("团子好可爱", at.timestamp_millis()),
    )
    .await
    .unwrap();
    db.execute_unprepared(&format!(
        "INSERT INTO agent_speech_said (id, audience, user_id, called, at, payload) VALUES \
         ('sd1', 'personal:{OWNER}', {OWNER}, true, NOW(), '{{\"line\":\"902\"}}')"
    ))
    .await
    .unwrap();
    use crate::models::entities::agent_messages;
    use sea_orm::EntityTrait;
    let line = |id: i32| async move {
        agent_messages::Entity::find_by_id(id)
            .one(db)
            .await
            .unwrap()
    };
    assert_eq!(
        line(901).await.unwrap().log_row.as_deref(),
        Some(rows[0].id.as_str())
    );

    // Forgotten here: the line, the memory that quotes it and what that came
    // from (her answer to it), then a forget of each one's row in her log
    // (`forget_lines`, here without the switch it waits on).
    let gone = crate::services::agent::memory::manage::forget_line(db, OWNER, "ses_a", 901)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        gone.iter().map(|line| line.id).collect::<Vec<_>>(),
        vec![901, 902]
    );
    for (line, row) in gone.iter().zip([&rows[0].id, &hers.id]) {
        let forget = super::talk::forget_row_of(db, OWNER, line)
            .await
            .unwrap()
            .expect("a forget of its row");
        assert_eq!(forget.object, format!("row:{row}"));
        // Once is enough.
        assert!(
            super::talk::forget_row_of(db, OWNER, line)
                .await
                .unwrap()
                .is_none()
        );
    }
    let held = store::rows(db, OWNER, PERSONAL).await.unwrap();
    for row in [&rows[0].id, &hers.id] {
        assert!(
            held.iter().any(|kept| kept.id == *row && kept.forgotten),
            "{row}"
        );
    }
    // Forgotten on another end: the next fold takes the line and its memory.
    store::forget(db, &owner, PERSONAL, &format!("row:{}", rows[1].id))
        .await
        .unwrap();
    super::talk::fold(db, &root, OWNER).await.unwrap();
    for gone in [901, 902, 903] {
        assert!(line(gone).await.is_none(), "{gone}");
    }
    let memories = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT id FROM agent_memories ORDER BY id",
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.try_get::<String>("", "id").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(memories, vec!["m_rain"]);
    // A line the log never had is forgotten here only.
    db.execute_unprepared(
        "INSERT INTO agent_messages (id, session_id, role, content, created_at) \
         VALUES (904, 'ses_a', 'user', '没进日志', NOW())",
    )
    .await
    .unwrap();
    let unlogged = crate::services::agent::memory::origins::Gone::of(&line(904).await.unwrap());
    assert!(
        super::talk::forget_row_of(db, OWNER, &unlogged)
            .await
            .unwrap()
            .is_none()
    );
    schema.drop().await;
}

/// The owner turns syncing her log off while her mind is on the Mac: the
/// server forces it back here, the site's copy being live. Off again with
/// her mind here, or while she lives on a device the site let its copy go
/// to, nothing moves.
#[tokio::test]
async fn syncing_off_brings_her_mind_back_from_a_device() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_sync_off").await else {
        return;
    };
    let db = &schema.db;
    let settings = on();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    let held = mac.epoch.expect("her mind is on the Mac");
    let grant = lease::sync_off(db, &settings, OWNER, T0 + MINUTE)
        .await
        .unwrap()
        .expect("back here");
    assert_eq!(
        (grant.holder.as_deref(), grant.how, grant.epoch),
        (Some(NODE), myriad_persona_log::How::Force, held + 1)
    );
    assert!(!store::account(db, OWNER).await.unwrap().unwrap().on());
    assert_eq!(
        lease::sync_off(db, &settings, OWNER, T0 + 2 * MINUTE)
            .await
            .unwrap(),
        None
    );
    use crate::services::persona_sync::lease as host;
    host::seed(db, "dev_home", "l-1", held as i64 + 2, host::State::Away)
        .await
        .unwrap();
    assert_eq!(
        lease::sync_off(db, &settings, OWNER, T0 + 3 * MINUTE)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        lease::standing(db)
            .await
            .unwrap()
            .unwrap()
            .holder
            .as_deref(),
        Some("dev_home")
    );
    schema.drop().await;
}

/// The shared lease cases (`core/crates/conformance/v2/lease/move.json`) run
/// through the server's wiring: the lease put where the server keeps it,
/// the move asked as the server asks it. Every case answers as recorded.
#[tokio::test]
async fn the_lease_conformance_cases_pass_through_the_servers_wiring() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_lease_cases").await else {
        return;
    };
    let db = &schema.db;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../core/crates/conformance/v2/lease/move.json");
    let file: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(file["call"], "lease.move");
    let mut ran = 0;
    for case in file["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let input = &case["input"];
        db.execute_unprepared("DELETE FROM agent_lease_ends; TRUNCATE agent_lease_grants;")
            .await
            .unwrap();
        let standing: Grant = serde_json::from_value(input["lease"].clone()).unwrap();
        db.execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "INSERT INTO agent_lease_grants (epoch, holder, issued, how, through, created_at) \
             VALUES ($1, $2, $3, $4, $5, NOW())",
            [
                (standing.epoch as i64).into(),
                standing.holder.clone().into(),
                standing.issued.to_string().into(),
                serde_json::to_value(standing.how)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .into(),
                standing.through.as_ref().map(|t| json!(t)).into(),
            ],
        ))
        .await
        .unwrap();
        // The cores the cases move her to are host cores.
        db.execute_unprepared(
            "INSERT INTO agent_lease_ends (device_id, core) VALUES ('dev_mac', 'host'), ('dev_win', 'host') \
             ON CONFLICT (device_id) DO UPDATE SET core = 'host'",
        )
        .await
        .unwrap();
        let settings = on();
        let request: myriad_persona_log::Request =
            serde_json::from_value(input["request"].clone()).unwrap();
        let issued: Rev = input["issued"].as_str().unwrap().parse().unwrap();
        let got = match lease::request_issued(db, &settings, request, T0, Some(issued)).await {
            Ok(lease::Outcome::Granted(grant)) => json!({ "granted": grant }),
            Ok(lease::Outcome::Refused(refusal)) => json!({ "refused": refusal }),
            Ok(lease::Outcome::NotAHost) => panic!("{name}: not a host"),
            Err(super::Error::Refused(_)) => json!({ "error": "bad_input" }),
            Err(error) => panic!("{name}: {error}"),
        };
        assert_eq!(
            canonical_bytes(&got),
            canonical_bytes(&case["output"]),
            "{name}\n     got {got}"
        );
        ran += 1;
    }
    assert!(ran >= 10);
    schema.drop().await;
}

/// The settings read from the environment: off unless switched on; a stop
/// time outside a minute to a day falls back to three minutes.
#[test]
fn settings_are_off_unless_switched_on() {
    let none = Settings::from_lookup(|_| None);
    assert_eq!(none, Settings::default());
    assert!(!none.enabled);
    let set = |pairs: &'static [(&'static str, &'static str)]| {
        Settings::from_lookup(move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| value.to_string())
        })
    };
    let on = set(&[
        ("HER_LOG_ENABLED", "on"),
        ("HER_LEASE_STOP_AFTER_SECS", "300"),
        ("HER_LOG_RETENTION_DAYS", "7"),
    ]);
    assert!(on.enabled);
    assert_eq!(on.stop_after_micros, 300_000_000);
    assert_eq!(on.retention_days, 7);
    let wrong = set(&[
        ("HER_LOG_ENABLED", "maybe"),
        ("HER_LEASE_STOP_AFTER_SECS", "10"),
    ]);
    assert!(!wrong.enabled);
    assert_eq!(wrong.stop_after_micros, 180_000_000);
}

/// What a computer sends stays within the contract's limits.
#[test]
fn batches_fit_the_frame_limits() {
    let mut side = Side::new("dev_mac");
    let text = "她记得的一件事。".repeat(500);
    for n in 0..300 {
        side.write(
            PERSONAL,
            &format!("memory:m{n}"),
            "memory.write",
            Author::Owner,
            Some(&text),
            T0 + n,
        );
    }
    let frames = side.send(PERSONAL, &Vector::new(), Vec::new());
    assert!(frames.len() >= 5, "{}", frames.len());
    for frame in &frames {
        let body = &frame["body"];
        assert!(body["rows"].as_array().unwrap().len() <= wire::BATCH_ROWS);
        assert!(body["payloads"].as_array().unwrap().len() <= wire::BATCH_PAYLOADS);
        let out = Outgoing {
            to: To::Sender,
            t: "log.rows",
            id: Some("rows_1".into()),
            body: body.clone(),
        };
        relay::encode(&out, 1, 0, 1).unwrap();
    }
    let total: usize = frames
        .iter()
        .map(|frame| frame["body"]["rows"].as_array().unwrap().len())
        .sum();
    assert_eq!(total, 300);
}

/// A body that did not come with its row is asked for again in the
/// `log.vector` that answers the batch, once in a link session, and taken
/// when it comes: both sides then hold the same bytes.
#[tokio::test]
async fn a_body_that_did_not_come_is_asked_for_once_and_taken_when_it_comes() {
    let Some(schema) = schema("her_log_ask").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let row = mac.write(
        PERSONAL,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes tea"),
        T0,
    );
    let reference = row.payload.clone().unwrap().reference;
    let data = mac.payloads.remove(&reference).unwrap();
    let frames = mac.send(PERSONAL, &Vector::new(), Vec::new());
    assert_eq!(
        frames[0]["body"]["withheld"],
        json!([{ "id": row.id, "why": "no_body" }])
    );
    let mut link = relay::Session::default();
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut link,
        &frames[0],
        T0,
    )
    .await
    .unwrap();
    let answer = delivered(&outs[0]);
    assert_eq!(answer["t"], "log.vector");
    assert_eq!(answer["body"]["ask"], json!([row.id]));
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        0
    );

    // Still without it: sent again as a row alone, and not asked for twice.
    let again = mac.take(&answer);
    assert_eq!(again.len(), 1);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut link,
        &again[0],
        T0,
    )
    .await
    .unwrap();
    assert!(delivered(&outs[0])["body"].get("ask").is_none());

    // It comes back: the server takes the body of the row it holds.
    mac.payloads.insert(reference, data.clone());
    let again = mac.take(&answer);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_mac",
        Core::Pc,
        &mut link,
        &again[0],
        T0,
    )
    .await
    .unwrap();
    assert!(delivered(&outs[0])["body"].get("ask").is_none());
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        1
    );
    // What it says is in the site's table with it, no new row needed.
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_memories WHERE id = 'tea'").await,
        1
    );
    let mut win = Side::new("dev_win");
    sync(db, &mut win, PERSONAL, T0 + MINUTE).await;
    assert_eq!(win.payloads.values().collect::<Vec<_>>(), vec![&data]);
    schema.drop().await;
}

/// The partner's computers hold only the partner's private talk and hers:
/// anyone else's private talk with her, kept here, is never sent to one,
/// over the link or in the first full download, and only her mind adds to
/// it.
#[tokio::test]
async fn a_partners_computer_never_gets_anyone_elses_talk() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_holder").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let mut win = Side::new("dev_win");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    mac.write(
        OTHER,
        "memory:theirs",
        "memory.write",
        Author::Her,
        Some("their cat is called Mochi"),
        T0,
    );
    let frame = mac.rows_frame(OTHER, mac.log(OTHER));
    exchange(db, &mut mac, vec![frame], T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, OTHER).await.unwrap().len(), 1);

    let vector = win.vector(OTHER);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut win.link,
        &vector,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(outs.len(), 1);
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    let row = win.write(
        OTHER,
        "memory:x",
        "memory.write",
        Author::Owner,
        Some("x"),
        T0,
    );
    let frame = win.rows_frame(OTHER, vec![row]);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut win.link,
        &frame,
        T0,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    assert_eq!(store::rows(db, OWNER, OTHER).await.unwrap().len(), 1);

    let sent = store::send(
        db,
        &root(),
        &owner(db).await,
        OTHER,
        &Vector::new(),
        Vec::new(),
        &pc(),
        2,
    )
    .await
    .unwrap();
    assert!(sent.not_held && sent.batches.is_empty());
    let link = super::full::issue(db, "dev_win", OTHER, 2, T0)
        .await
        .unwrap();
    let secret = link.path.trim_start_matches(super::full::PATH);
    let download = super::full::redeem(db, &root(), OWNER, "dev_win", secret, T0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(download["rows"], json!([]));
    assert_eq!(download["payloads"], json!([]));
    schema.drop().await;
}

/// A body with a key in it is not kept, even when the sender carried it:
/// the row is, and the body stays where it was written.
#[tokio::test]
async fn a_body_holding_a_key_is_not_taken() {
    let Some(schema) = schema("her_log_secret").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let row = mac.write(
        PERSONAL,
        "memory:deploy",
        "memory.write",
        Author::Owner,
        Some("伙伴的 token: example-only-not-real"),
        T0,
    );
    // Carried anyway, past the sender's own check.
    let frame = mac.rows_frame(PERSONAL, vec![row.clone()]);
    exchange(db, &mut mac, vec![frame], T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, PERSONAL).await.unwrap().len(), 1);
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        0
    );
    // The sender's own check withholds it for good: nothing to ask for.
    let frames = mac.send(PERSONAL, &Vector::new(), Vec::new());
    assert_eq!(
        frames[0]["body"]["withheld"],
        json!([{ "id": row.id, "why": "secret" }])
    );
    schema.drop().await;
}

/// A phone or XR holds no log: its link is no host's, so it gets no rows,
/// sends none, and is never her mind.
#[tokio::test]
async fn a_phone_gets_no_log() {
    let Some(schema) = schema("her_log_child").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    mac.write(
        PERSONAL,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes tea"),
        T0,
    );
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, PERSONAL).await.unwrap().len(), 1);

    let mut phone = Side::new("dev_phone");
    let vector = phone.vector(PERSONAL);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_phone",
        Core::Child,
        &mut phone.link,
        &vector,
        T0 + MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(outs.len(), 1);
    assert_eq!(delivered(&outs[0])["t"], "error");
    let row = phone.write(
        PERSONAL,
        "memory:x",
        "memory.write",
        Author::Owner,
        Some("x"),
        T0,
    );
    let frame = phone.rows_frame(PERSONAL, vec![row]);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_phone",
        Core::Child,
        &mut phone.link,
        &frame,
        T0 + MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["t"], "error");
    assert_eq!(store::rows(db, OWNER, PERSONAL).await.unwrap().len(), 1);
    schema.drop().await;
}

/// Two accounts keep two logs: the same row and node ids under each are
/// each account's own, a computer of one never gets the other's rows or
/// bodies, and its partner's private talk is not the other's to ask for.
#[tokio::test]
async fn two_accounts_keep_two_logs() {
    use super::test_partner::OTHER_PARTNER;
    let Some(schema) = schema("her_log_accounts").await else {
        return;
    };
    let db = &schema.db;
    let other = OWNER + 1;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username) VALUES ({other}, 'other')"
    ))
    .await
    .unwrap();
    store::start(db, other).await.unwrap();
    super::test_partner::give(db, other, OTHER_PARTNER).await;
    let theirs = format!("personal:{OTHER_PARTNER}");

    // The same device id, so the same row ids, in both accounts.
    let mut mine = Side::new("dev_mac");
    let mut yours = Side::of("dev_mac", other, OTHER_PARTNER);
    mine.write(
        OWN,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes tea"),
        T0,
    );
    yours.write(
        OWN,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes coffee"),
        T0,
    );
    yours.write(
        &theirs,
        "memory:walk",
        "memory.write",
        Author::Owner,
        Some("walks at night"),
        T0,
    );
    sync(db, &mut mine, OWN, T0 + MINUTE).await;
    sync(db, &mut yours, OWN, T0 + MINUTE).await;
    sync(db, &mut yours, &theirs, T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, OWN).await.unwrap().len(), 1);
    assert_eq!(store::rows(db, other, OWN).await.unwrap().len(), 1);
    assert!(store::rows(db, OWNER, &theirs).await.unwrap().is_empty());

    let mut win = Side::new("dev_win");
    sync(db, &mut win, OWN, T0 + 2 * MINUTE).await;
    assert!(win.payloads.values().any(|data| says(data, "likes tea")));
    assert!(win.payloads.values().all(|data| !says(data, "coffee")));
    let mut their_win = Side::of("dev_win", other, OTHER_PARTNER);
    sync(db, &mut their_win, OWN, T0 + 2 * MINUTE).await;
    sync(db, &mut their_win, &theirs, T0 + 2 * MINUTE).await;
    assert!(their_win.payloads.values().any(|data| says(data, "coffee")));
    assert!(
        their_win
            .payloads
            .values()
            .any(|data| says(data, "at night"))
    );
    assert!(
        their_win
            .payloads
            .values()
            .all(|data| !says(data, "likes tea"))
    );

    // The other partner's private talk is not this account's computer's.
    let vector = win.vector(&theirs);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_win",
        Core::Pc,
        &mut win.link,
        &vector,
        T0 + 3 * MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(delivered(&outs[0])["body"]["code"], "not_holder");
    schema.drop().await;
}

/// A node taken back from sync on a computer is a forget on the server
/// (it is never a home): its bodies go there and its key with them. A
/// computer whose core reads retracts gets it before anything else; one
/// older than ABI 2 gets no rows at all while it is to go (`tooOld`),
/// only the server's vector, and so does its first full download.
#[tokio::test]
async fn a_retract_is_a_forget_here_and_no_row_goes_to_an_older_core() {
    let Some(schema) = schema("her_log_retract").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    mac.write(
        PERSONAL,
        "node:lamp",
        "node.created",
        Author::Owner,
        Some("the lamp"),
        T0,
    );
    mac.write(
        PERSONAL,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some("likes tea"),
        T0,
    );
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        2
    );
    let retract = mac.write(
        PERSONAL,
        "node:lamp",
        "retract",
        Author::Owner,
        None,
        T0 + MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + 2 * MINUTE).await;
    let ledger = store::ledger(db, OWNER, PERSONAL).await.unwrap();
    assert!(
        ledger
            .iter()
            .any(|entry| entry.is_retract() && entry.target == "node:lamp")
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        1,
        "the lamp's body is gone, the tea's stays"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_object_keys WHERE object = 'node:lamp'"
        )
        .await,
        0
    );

    // A computer whose core reads retracts gets it first, and the lamp
    // only as a stub.
    let mut win = Side::new("dev_win");
    sync(db, &mut win, PERSONAL, T0 + 3 * MINUTE).await;
    let log = win.log(PERSONAL);
    assert!(log.iter().any(|row| row.id == retract.id));
    assert!(
        log.iter()
            .filter(|row| row.object == "node:lamp" && row.kind != "retract")
            .all(|row| row.forgotten)
    );
    assert!(win.payloads.values().any(|data| says(data, "likes tea")));
    assert!(win.payloads.values().all(|data| !says(data, "the lamp")));

    // One older than ABI 2: nothing, though it lacks the tea too.
    let mut old = Side::new("dev_old");
    old.link = relay::Session::new(relay::peer_abi(&[]));
    let vector = old.vector(PERSONAL);
    let outs = relay::take(
        db,
        &root(),
        &on(),
        OWNER,
        "dev_old",
        Core::Pc,
        &mut old.link,
        &vector,
        T0 + 3 * MINUTE,
    )
    .await
    .unwrap();
    let ts: Vec<&str> = outs.iter().map(|out| out.t).collect();
    assert_eq!(ts, ["log.vector"]);
    let sent = store::send(
        db,
        &root(),
        &owner(db).await,
        PERSONAL,
        &Vector::new(),
        Vec::new(),
        &pc(),
        1,
    )
    .await
    .unwrap();
    assert!(sent.too_old && sent.batches.is_empty());
    let link = super::full::issue(db, "dev_old", PERSONAL, 1, T0)
        .await
        .unwrap();
    let secret = link.path.trim_start_matches(super::full::PATH);
    let download = super::full::redeem(db, &root(), OWNER, "dev_old", secret, T0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(download["tooOld"], true);
    assert_eq!(download["rows"], json!([]));
    schema.drop().await;
}

/// A node someone else's in her own audience, learnt from its created row
/// in one batch, keeps every later body of it off the server, in whatever
/// batch it comes: the server keeps the node and gives it to the wire.
#[tokio::test]
async fn a_node_of_someone_else_in_hers_stays_bodiless_across_batches() {
    let Some(schema) = schema("her_log_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    // A computer that does not go by the core's ids writes a person's node
    // into her own audience, and sends its bodies as they are.
    let created = mac.write_body(
        OWN,
        "node:alice",
        "node.created",
        Author::Owner,
        Some(json!({
            "key": "person:alice",
            "kind": "person",
            "name": "Alice",
            "saidBy": ["her"],
            "sync": "shared",
            "version": 1,
        })),
        T0,
    );
    let frame = mac.rows_frame(OWN, vec![created]);
    exchange(db, &mut mac, vec![frame], T0).await;
    assert_eq!(
        store::elsewhere(db, OWNER, OWN).await.unwrap(),
        ["node:alice"]
    );
    let span = mac.write(
        OWN,
        "node:alice",
        "node.span",
        Author::Owner,
        Some("Alice said she moved"),
        T0 + MINUTE,
    );
    let frame = mac.rows_frame(OWN, vec![span.clone()]);
    exchange(db, &mut mac, vec![frame], T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, OWN).await.unwrap().len(), 2);
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        0
    );
    let sent = store::send(
        db,
        &root(),
        &owner(db).await,
        OWN,
        &Vector::new(),
        Vec::new(),
        &pc(),
        2,
    )
    .await
    .unwrap();
    assert!(sent.batches.iter().all(|batch| batch.payloads.is_empty()));
    schema.drop().await;
}

/// A stub kept for its place of her mood about the partner under
/// `local-owner` (a host's fault: held back whole) is filled when the same
/// row comes moved to the partner's id: the server then holds it whole, its
/// body too, and looks it up by the id it names now. When the moved row
/// comes as a stub too, the held stub takes its envelope (`relabelled`).
#[tokio::test]
async fn a_stub_held_back_under_the_old_id_is_filled_or_relabelled_by_the_row_moved() {
    use myriad_persona_log::partner::{LEGACY, Move};
    let Some(schema) = schema("her_log_filled").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let row = Row {
        version: LOG_VERSION,
        id: "dev_mac_walk".to_string(),
        origin: "dev_mac".to_string(),
        author: Author::Her,
        epoch: Some(0),
        dseq: Some(1),
        hlc: myriad_persona_log::clock::next(None, T0, 0, "dev_mac").unwrap(),
        audience: OWN.to_string(),
        subject: None,
        object: format!("affect:{LEGACY}"),
        kind: "affect.change".to_string(),
        payload: Some(Payload {
            reference: "blob:dev_mac_walk".to_string(),
            key: None,
        }),
        replicate: Replicate::Shared,
        forgotten: false,
        to: None,
        takes: Vec::new(),
    };
    let stub = wire::Batch {
        audience: OWN.to_string(),
        rows: vec![row.stub()],
        payloads: Vec::new(),
        withheld: Vec::new(),
        more: None,
    };
    let said = store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        stub,
        &Default::default(),
        T0,
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_rows WHERE object = 'affect:local-owner' AND forgotten"
        )
        .await,
        1,
        "{said:?}"
    );

    let moved = myriad_persona_log::partner::row(
        &row,
        &Move {
            from: LEGACY.to_string(),
            to: PARTNER.to_string(),
        },
    );
    assert_eq!(moved.object, format!("affect:{PARTNER}"));
    mac.payloads.insert(
        "blob:dev_mac_walk".to_string(),
        canonical_bytes(&body_of(
            "affect.change",
            OWN,
            &moved.object,
            "a quiet evening",
            T0,
        )),
    );
    let frame = mac.rows_frame(OWN, vec![moved.clone()]);
    exchange(db, &mut mac, vec![frame], T0 + MINUTE).await;
    assert_eq!(store::rows(db, OWNER, OWN).await.unwrap(), [moved]);
    assert_eq!(
        count(
            db,
            &format!(
                "SELECT COUNT(*) FROM agent_log_rows \
                 WHERE object = 'affect:{PARTNER}' AND NOT forgotten"
            )
        )
        .await,
        1
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_rows WHERE object = 'affect:local-owner'"
        )
        .await,
        0
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        1
    );

    // The same again, the moved row coming as a stub too (forgotten where it
    // was moved): the held stub takes its envelope and stays a stub.
    let earlier = Row {
        id: "dev_mac_mood".to_string(),
        dseq: Some(2),
        hlc: myriad_persona_log::clock::next(Some(&row.hlc), T0, 0, "dev_mac").unwrap(),
        payload: Some(Payload {
            reference: "blob:dev_mac_mood".to_string(),
            key: None,
        }),
        ..row.clone()
    };
    let as_held = wire::Batch {
        audience: OWN.to_string(),
        rows: vec![earlier.stub()],
        payloads: Vec::new(),
        withheld: Vec::new(),
        more: None,
    };
    store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        as_held,
        &Default::default(),
        T0 + MINUTE,
    )
    .await
    .unwrap();
    let moved_stub = myriad_persona_log::partner::row(
        &earlier,
        &Move {
            from: LEGACY.to_string(),
            to: PARTNER.to_string(),
        },
    )
    .stub();
    let taken = store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        wire::Batch {
            audience: OWN.to_string(),
            rows: vec![moved_stub.clone()],
            payloads: Vec::new(),
            withheld: Vec::new(),
            more: None,
        },
        &Default::default(),
        T0 + MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(taken.relabelled, [earlier.id.clone()], "{taken:?}");
    let held = store::rows(db, OWNER, OWN).await.unwrap();
    assert!(held.contains(&moved_stub));
    assert_eq!(
        count(
            db,
            &format!(
                "SELECT COUNT(*) FROM agent_log_rows \
                 WHERE id = 'dev_mac_mood' AND object = 'affect:{PARTNER}' AND forgotten"
            )
        )
        .await,
        1
    );
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        1
    );

    // The site never writes a forget about the partner under an id it does
    // not go by: it would forget under it later, once moved.
    let refused = store::forget(db, &owner(db).await, OWN, &format!("affect:{LEGACY}")).await;
    assert!(
        matches!(refused, Err(super::Error::Refused(_))),
        "{refused:?}"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_rows WHERE kind = 'forget'"
        )
        .await,
        0
    );

    // Whole this time, but the ledger here takes it away: the site forgot
    // her mood towards the partner. The held stub takes the moved envelope
    // and stays a stub: relabelled, not filled, and no payload is kept.
    let rain = Row {
        id: "dev_mac_rain".to_string(),
        dseq: Some(3),
        hlc: myriad_persona_log::clock::next(Some(&earlier.hlc), T0, 0, "dev_mac").unwrap(),
        payload: Some(Payload {
            reference: "blob:dev_mac_rain".to_string(),
            key: None,
        }),
        ..row.clone()
    };
    store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        wire::Batch {
            audience: OWN.to_string(),
            rows: vec![rain.stub()],
            payloads: Vec::new(),
            withheld: Vec::new(),
            more: None,
        },
        &Default::default(),
        T0 + 2 * MINUTE,
    )
    .await
    .unwrap();
    store::forget(db, &owner(db).await, OWN, &format!("affect:{PARTNER}"))
        .await
        .unwrap();
    let moved_rain = myriad_persona_log::partner::row(
        &rain,
        &Move {
            from: LEGACY.to_string(),
            to: PARTNER.to_string(),
        },
    );
    mac.payloads.insert(
        "blob:dev_mac_rain".to_string(),
        canonical_bytes(&body_of(
            "affect.change",
            OWN,
            &moved_rain.object,
            "rain on the window",
            T0,
        )),
    );
    let frame = mac.rows_frame(OWN, vec![moved_rain]);
    let taken = store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        serde_json::from_value(frame["body"].clone()).unwrap(),
        &Default::default(),
        T0 + 2 * MINUTE,
    )
    .await
    .unwrap();
    assert_eq!(taken.relabelled, [rain.id.clone()], "{taken:?}");
    assert!(taken.filled.is_empty(), "{taken:?}");
    assert_eq!(
        count(
            db,
            &format!(
                "SELECT COUNT(*) FROM agent_log_rows \
                 WHERE id = 'dev_mac_rain' AND object = 'affect:{PARTNER}' AND forgotten"
            )
        )
        .await,
        1
    );
    // The forget took the walk's payload too; none is left.
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_log_payloads").await,
        0
    );

    // On the server a move never changes a subject (`own:` has none, and no
    // side holds `personal:local-owner`), so restate's subject column is
    // checked on its own: a group's stub about one member, restated about
    // another.
    let about = Row {
        id: "dev_mac_group".to_string(),
        audience: GROUP.to_string(),
        subject: Some("tg_1".to_string()),
        object: "memory:dev_mac_group".to_string(),
        kind: "memory.write".to_string(),
        dseq: Some(1),
        payload: Some(Payload {
            reference: "blob:dev_mac_group".to_string(),
            key: None,
        }),
        ..row.clone()
    }
    .stub();
    store::take(
        db,
        &root(),
        &owner(db).await,
        "dev_mac",
        wire::Batch {
            audience: GROUP.to_string(),
            rows: vec![about.clone()],
            payloads: Vec::new(),
            withheld: Vec::new(),
            more: None,
        },
        &Default::default(),
        T0 + 2 * MINUTE,
    )
    .await
    .unwrap();
    store::restate(
        db,
        OWNER,
        &Row {
            subject: Some("tg_2".to_string()),
            ..about
        },
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_log_rows WHERE id = 'dev_mac_group' AND subject = 'tg_2'"
        )
        .await,
        1
    );
    schema.drop().await;
}

/// A log of the shape from before it was one per account that holds rows is
/// kept as it is by the startup heal, and her log stays off while it is
/// there, switched on or not; emptied, the heal makes it again and her log
/// may run.
#[tokio::test]
async fn her_log_stays_off_while_a_log_of_the_old_shape_holds_rows() {
    let Some(schema) = schema("her_log_old_shape").await else {
        return;
    };
    let db = &schema.db;
    let heal = include_str!("../../../migrations/persona_log.sql");
    // As the schema check leaves one: keyed by row id, `user_id` added and
    // nullable, the unique place without it.
    db.execute_unprepared(
        "DROP TABLE agent_log_payloads, agent_log_rows CASCADE;
         CREATE TABLE agent_log_rows (
             id VARCHAR(512) PRIMARY KEY, audience VARCHAR(512) NOT NULL,
             origin VARCHAR(64) NOT NULL, dseq BIGINT NOT NULL, hlc VARCHAR(96) NOT NULL,
             object VARCHAR(512) NOT NULL, subject VARCHAR(512), kind VARCHAR(64) NOT NULL,
             forgotten BOOLEAN NOT NULL DEFAULT false, envelope JSONB NOT NULL,
             received_from VARCHAR(64) NOT NULL, received_at TIMESTAMPTZ NOT NULL,
             user_id INTEGER);
         CREATE UNIQUE INDEX idx_agent_log_rows_place ON agent_log_rows (audience, origin, dseq);
         CREATE INDEX idx_agent_log_rows_object ON agent_log_rows (audience, object);
         CREATE INDEX idx_agent_log_rows_subject ON agent_log_rows (audience, subject);
         CREATE TABLE agent_log_payloads (
             row_id VARCHAR(512) PRIMARY KEY REFERENCES agent_log_rows(id) ON DELETE CASCADE,
             sealed BYTEA NOT NULL, created_at TIMESTAMPTZ NOT NULL, user_id INTEGER);
         CREATE TABLE agent_log_ledger (target VARCHAR(512) PRIMARY KEY);
         INSERT INTO agent_log_rows (id, audience, origin, dseq, hlc, object, kind, envelope,
                                     received_from, received_at)
             VALUES ('dev_old_1', 'own:', 'dev_old', 1, 'h', 'affect:x', 'affect.change', '{}',
                     'dev_old', now());
         INSERT INTO agent_log_ledger VALUES ('memory:m1');",
    )
    .await
    .unwrap();
    db.execute_unprepared(heal).await.unwrap();
    let left = super::old_shape(db).await.unwrap();
    assert_eq!(
        left.as_deref(),
        Some("agent_log_* keyed by row id, agent_log_ledger")
    );
    assert_eq!(count(db, "SELECT COUNT(*) FROM agent_log_rows").await, 1);
    assert!(!super::admit(db, &on()).await);
    assert!(!super::admit(db, &Settings::default()).await);

    db.execute_unprepared("DELETE FROM agent_log_rows; DELETE FROM agent_log_ledger")
        .await
        .unwrap();
    db.execute_unprepared(heal).await.unwrap();
    assert_eq!(super::old_shape(db).await.unwrap(), None);
    assert!(super::admit(db, &on()).await);
    assert!(!super::admit(db, &Settings::default()).await);
    schema.drop().await;
}

// ------------------------------------------------- her mind on another core

/// Where her mind is, read as every process reads it.
async fn settled(db: &DatabaseConnection) -> super::pen::Pen {
    super::pen::settle_for(db, &on(), Some(OWNER))
        .await
        .unwrap()
}

/// A line she said, as the ledger writes it.
fn said(text: &str, at: i64) -> Value {
    json!({
        "at": at,
        "text": text,
        "place": "web",
        "source": "reply",
        "called": true,
        "exit": "web",
        "extent": "full",
    })
}

/// The Mac asks for her mind and gets it: from then on nothing on the
/// server thinks as her. Not a thought, not a turn, not a driver tick, not
/// a row of hers; a run is refused as her being on another device.
#[tokio::test]
async fn while_her_mind_is_on_the_mac_the_server_does_not_think() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_pen_away").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    assert_eq!(settled(db).await, super::pen::Pen::Here);
    assert!(super::pen::think().is_some());

    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "place" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    let epoch = mac.epoch.expect("the Mac holds her");
    assert_eq!(
        super::pen::current(),
        super::pen::Pen::Away {
            holder: "dev_mac".into(),
            epoch
        }
    );
    assert!(super::pen::think().is_none());
    use crate::services::persona_sync::lease as host;
    assert_eq!(host::place(), host::Where::MindOn("dev_mac".into()));
    assert!(host::paused("a driver of hers in a test"));
    let refused = host::refuse_while_away().unwrap_err();
    assert_eq!(refused.code(), Some("mind_elsewhere"));
    assert!(host::refuse_work_while_away().is_err());
    // Every agent turn passes the same gate first.
    let turn = crate::services::agent::AgentTurnBudget::run(
        db,
        OWNER,
        "agent.process",
        "t".into(),
        Box::pin(async { Ok::<_, String>(()) }),
    )
    .await;
    assert_eq!(turn, Err("her mind is on another device now".into()));
    // No row of hers is written here.
    let owner = owner(db).await;
    let hers = store::write_hers(
        db,
        &root(),
        &owner,
        PERSONAL,
        None,
        "speech:s1",
        "speech.said",
        &said("在吗", 1),
    )
    .await;
    assert!(hers.is_err());
    super::pen::reset_for_test();
    schema.drop().await;
}

/// While she lives on a device the site let its copy go to (H3e: her lease
/// went there with the move), no host core takes her mind by asking, not
/// even "come here": only a move moves her. The site, not being her then,
/// keeps its pen here (its Work runs as the plain assistant).
#[tokio::test]
async fn while_she_lives_on_a_device_only_a_move_moves_her() {
    let Some(schema) = schema("her_log_pen_copy_away").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    use crate::services::persona_sync::lease as host;
    host::seed(db, "dev_home", "l-1", 2, host::State::Away)
        .await
        .unwrap();
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "force" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert_eq!(mac.epoch, None, "no grant for the Mac");
    let standing = lease::standing(db).await.unwrap().unwrap();
    assert_eq!(
        (standing.holder.as_deref(), standing.epoch),
        (Some("dev_home"), 2)
    );
    assert_eq!(settled(db).await, super::pen::Pen::Here);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// Asking for her mind while the server is in the middle of a thought:
/// nothing new starts, and the grant goes out only once that thought ends.
/// The ask is driven until it has stopped anything new from starting (the
/// pen away from here), however long what comes before that takes: what is
/// looked at is that point, not a time.
#[tokio::test]
async fn asking_for_her_waits_for_the_servers_thought_in_hand() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_pen_quiet").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let thought = super::pen::think().expect("she thinks here");
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    let root = root();
    let settings = on();
    {
        let asking = relay::take(
            db,
            &root,
            &settings,
            OWNER,
            "dev_mac",
            Core::Pc,
            &mut mac.link,
            &ask,
            T0,
        );
        tokio::pin!(asking);
        std::future::poll_fn(|cx| {
            assert!(asking.as_mut().poll(cx).is_pending(), "the grant waits");
            if super::pen::here() {
                std::task::Poll::Pending
            } else {
                std::task::Poll::Ready(())
            }
        })
        .await;
        assert!(super::pen::think().is_none(), "nothing new starts");
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM agent_lease_grants WHERE holder = 'dev_mac'"
            )
            .await,
            0
        );
        drop(thought);
        let outs = asking.await.unwrap();
        assert!(outs.iter().any(|out| out.t == "lease.grant"));
        assert_eq!(super::pen::thinking(), 0);
    }
    super::pen::reset_for_test();
    schema.drop().await;
}

/// The Mac gives her back with rows the server does not have yet: she
/// thinks on the server only once those arrived, and what she says here
/// then is a row of hers at the server's epoch, which the Mac reads.
#[tokio::test]
async fn handed_back_she_catches_up_before_she_thinks() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_pen_back").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    mac.write_body(
        PERSONAL,
        "speech:m1",
        "speech.said",
        Author::Her,
        Some(said("我在 Mac 这边。", 1)),
        T0,
    );
    sync(db, &mut mac, PERSONAL, T0).await;
    // A line the Mac wrote just before it locked, not synced yet.
    let late = mac.write_body(
        PERSONAL,
        "speech:m2",
        "speech.said",
        Author::Her,
        Some(said("先睡了", 2)),
        T0 + 1,
    );
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_back"),
        json!({ "epoch": mac.epoch, "through": { PERSONAL: 2 } }),
    );
    exchange(db, &mut mac, vec![yielded], T0 + MINUTE).await;
    assert!(matches!(
        super::pen::current(),
        super::pen::Pen::CatchingUp { ref behind, .. } if behind.get(PERSONAL) == Some(&2)
    ));
    assert!(super::pen::think().is_none(), "not before she caught up");
    use crate::services::persona_sync::lease as host;
    assert_eq!(host::place(), host::Where::MindOn(host::SITE.into()));

    let rows = mac.rows_frame(PERSONAL, vec![late]);
    exchange(db, &mut mac, vec![rows], T0 + MINUTE).await;
    assert_eq!(super::pen::current(), super::pen::Pen::Here);
    assert!(super::pen::think().is_some());

    let owner = owner(db).await;
    let row = store::write_hers(
        db,
        &root(),
        &owner,
        PERSONAL,
        None,
        "speech:web1",
        "speech.said",
        &said("我在网页这边。", 3),
    )
    .await
    .unwrap();
    let standing = lease::standing(db).await.unwrap().unwrap();
    assert_eq!(standing.from.as_deref(), Some("dev_mac"));
    assert_eq!(
        (row.origin.as_str(), row.epoch),
        (NODE, Some(standing.epoch))
    );
    sync(db, &mut mac, PERSONAL, super::now()).await;
    assert!(
        mac.log(PERSONAL)
            .iter()
            .any(|held| held.id == row.id && held.kind == "speech.said")
    );
    super::pen::reset_for_test();
    schema.drop().await;
}

/// Her records go into her log by comparing (b1): what is new or changed is
/// written once, a diary entry gone is written deleted (never a forget) and
/// live again when it comes back, and a second comparison with nothing
/// changed writes nothing. Her rows only while the site holds
/// the pen; then only what the owner edits here (her persona, her wardrobe).
#[tokio::test]
async fn her_records_go_into_her_log_by_comparing() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_state").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    let diary = |id: &str, content: &str| {
        format!(
            "INSERT INTO agent_diary (id, user_id, content, source, created_at) \
             VALUES ('{id}', {OWNER}, '{content}', 'chat', now())"
        )
    };
    db.execute_unprepared(&diary("d1", "一起看了雨"))
        .await
        .unwrap();
    db.execute_unprepared(&diary("d2", "说到了猫"))
        .await
        .unwrap();
    let state_rows = |rows: Vec<Row>| {
        let mut rows: Vec<(String, String, Author)> = rows
            .into_iter()
            .filter(|row| row.object.starts_with("state:"))
            .map(|row| (row.kind, row.object, row.author))
            .collect();
        rows.sort();
        rows
    };

    let first = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((first.written, first.gone), (2, 0));
    assert_eq!(
        state_rows(store::rows(db, OWNER, PERSONAL).await.unwrap()),
        vec![
            ("state.write".into(), "state:diary:d1".into(), Author::Her),
            ("state.write".into(), "state:diary:d2".into(), Author::Her),
        ]
    );
    let again = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((again.written, again.gone), (0, 0));

    db.execute_unprepared("UPDATE agent_diary SET content = '说到了两只猫' WHERE id = 'd2'")
        .await
        .unwrap();
    db.execute_unprepared("DELETE FROM agent_diary WHERE id = 'd1'")
        .await
        .unwrap();
    let changed = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((changed.written, changed.gone), (1, 1));
    let rows = state_rows(store::rows(db, OWNER, PERSONAL).await.unwrap());
    assert!(!rows.iter().any(|(kind, _, _)| kind == "forget"));
    for object in ["state:diary:d1", "state:diary:d2"] {
        assert_eq!(
            rows.iter()
                .filter(|(kind, of, _)| kind == "state.write" && of == object)
                .count(),
            2,
            "{object}"
        );
    }
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let held: Vec<&Row> = rows
        .iter()
        .filter(|row| row.object == "state:diary:d1")
        .collect();
    let bodies = store::bodies(db, &root, OWNER, PERSONAL, &held)
        .await
        .unwrap();
    let states: BTreeSet<String> = bodies
        .values()
        .map(|body| body["state"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(states, BTreeSet::from(["live".into(), "deleted".into()]));

    // The entry back under its id: live again, written once more.
    db.execute_unprepared(&diary("d1", "一起看了雨"))
        .await
        .unwrap();
    let back = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((back.written, back.gone), (1, 0));

    // Her mind on the Mac: her diary is not compared here.
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    db.execute_unprepared(&diary("d3", "Mac 上的她不在这里写"))
        .await
        .unwrap();
    let elsewhere = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((elsewhere.written, elsewhere.gone), (0, 0));
    schema.drop().await;
}

/// Her memories go into her log by comparing (b2): one said in the owner's
/// talk and one of her own are written, a group's never; one taking
/// another's place is written with what it replaces and the other retired
/// by it; one in use again is restored; one gone from the site's table is
/// retired as deleted; and comparing again writes nothing.
#[tokio::test]
async fn her_memories_go_into_her_log_by_comparing() {
    let Some(schema) = schema("her_log_memories").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    // Her own are kept with no account, as `unified::own` writes them; a
    // private one with its people.
    let memory = |id: &str, kind: &str, content: &str, venue: &str| {
        let (user, members) = match venue {
            "own" => ("NULL".to_string(), "[]".to_string()),
            _ => (OWNER.to_string(), format!("[{OWNER}]")),
        };
        format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, created_at, updated_at) VALUES ('{id}', {user}, '{kind}', \
             '{content}', 'chat', '{venue}', '{members}'::jsonb, \
             '[{{\"name\": \"茶\", \"aliases\": [\"tea\"]}}]'::jsonb, now(), now(), now())"
        )
    };
    for sql in [
        memory("m1", "preference", "喜欢茶", "private"),
        memory("m2", "narrative", "第一次一起看雨", "own"),
        memory("m3", "fact", "群里有人养蜂", "group:telegram:-100"),
        // Another account was in it: not the owner's talk alone.
        memory("m5", "fact", "和别人一起说的", "private").replace(
            &format!("'[{OWNER}]'::jsonb"),
            &format!("'[{OWNER}, 99]'::jsonb"),
        ),
        // Words her log does not take.
        memory("m6", "fact", " ", "private"),
    ] {
        db.execute_unprepared(&sql).await.unwrap();
    }
    let memory_rows = |rows: Vec<Row>| {
        let mut rows: Vec<(String, String)> = rows
            .into_iter()
            .filter(|row| row.object.starts_with("memory:"))
            .map(|row| (row.kind, row.object))
            .collect();
        rows.sort();
        rows
    };
    let counts = |compared: super::memories::Compared| {
        (compared.written, compared.retired, compared.restored)
    };

    let first = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(first.memories), (2, 0, 0));
    assert_eq!(first.memories.skipped, 1, "the empty one, looked at once");
    assert_eq!(
        memory_rows(store::rows(db, OWNER, PERSONAL).await.unwrap()),
        vec![("memory.write".into(), "memory:m1".into())]
    );
    assert_eq!(
        memory_rows(store::rows(db, OWNER, OWN).await.unwrap()),
        vec![("memory.write".into(), "memory:m2".into())]
    );
    assert!(
        store::audiences(db, OWNER)
            .await
            .unwrap()
            .iter()
            .all(|audience| !audience.starts_with("group:"))
    );
    let again = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(again.memories, super::memories::Compared::default());

    // m4 takes m1's place: hers, and kept for two moments.
    db.execute_unprepared(&memory("m4", "preference", "喜欢绿茶", "private"))
        .await
        .unwrap();
    db.execute_unprepared(
        "UPDATE agent_memories SET speaker = 'agent' WHERE id = 'm4'; \
         INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
         VALUES ('m4', E'有人问喝什么时\\n说起绿茶时', now())",
    )
    .await
    .unwrap();
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'superseded', \
         superseded_by = 'm4' WHERE id = 'm1'",
    )
    .await
    .unwrap();
    let replaced = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(replaced.memories), (1, 1, 0));
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let mine: Vec<&Row> = rows
        .iter()
        .filter(|row| row.object.starts_with("memory:"))
        .collect();
    let bodies = store::bodies(db, &root, OWNER, PERSONAL, &mine)
        .await
        .unwrap();
    let body_of = |object: &str, kind: &str| {
        let row = mine
            .iter()
            .find(|row| row.object == object && row.kind == kind)
            .unwrap();
        bodies[&row.id].clone()
    };
    assert_eq!(
        body_of("memory:m4", "memory.write")["replaces"],
        json!(["memory:m1"])
    );
    assert_eq!(
        body_of("memory:m4", "memory.write")["cues"],
        json!(["茶", "tea"])
    );
    let m4 = body_of("memory:m4", "memory.write");
    assert_eq!(
        (&m4["speaker"], &m4["source"], &m4["when"]),
        (
            &json!("her"),
            &json!("chat"),
            &json!(["有人问喝什么时", "说起绿茶时"])
        )
    );
    assert_eq!(
        body_of("memory:m1", "memory.write")["speaker"],
        json!("partner")
    );
    assert_eq!(
        body_of("memory:m1", "memory.retire"),
        json!({ "at": body_of("memory:m1", "memory.retire")["at"], "why": "superseded", "by": "memory:m4" })
    );

    // m1 in use again; m2 gone from the table.
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NULL, invalid_reason = NULL, superseded_by = NULL \
         WHERE id = 'm1'",
    )
    .await
    .unwrap();
    db.execute_unprepared("DELETE FROM agent_memories WHERE id = 'm2'")
        .await
        .unwrap();
    let back = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(back.memories), (0, 1, 1));
    assert_eq!(
        memory_rows(store::rows(db, OWNER, OWN).await.unwrap()),
        vec![
            ("memory.retire".into(), "memory:m2".into()),
            ("memory.write".into(), "memory:m2".into()),
        ]
    );
    let still = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(still.memories), (0, 0, 0));
    schema.drop().await;
}

/// A memory the owner has her forget goes from her log as a forget, never a
/// retire (b2): an owner's forget with no epoch, the words of every row of it
/// gone, its digest gone with it, so comparing after it left the table writes
/// nothing; a forget rolled back leaves nothing; one only retired is retired.
#[tokio::test]
async fn a_memory_forgotten_here_is_forgotten_in_her_log() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("her_log_memory_forget").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    for (id, content) in [("m1", "喜欢茶"), ("m2", "喜欢咖啡")] {
        db.execute_unprepared(&format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, created_at, updated_at) VALUES ('{id}', {OWNER}, 'preference', \
             '{content}', 'chat', 'private', '[{OWNER}]'::jsonb, '[]'::jsonb, now(), now(), now())"
        ))
        .await
        .unwrap();
    }
    let counts = |compared: super::memories::Compared| {
        (compared.written, compared.retired, compared.restored)
    };
    let first = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(first.memories), (2, 0, 0));
    let words_of = |object: &str| {
        format!(
            "SELECT COUNT(*) FROM agent_log_payloads p JOIN agent_log_rows r ON r.id = p.row_id \
             WHERE r.object = '{object}'"
        )
    };
    assert_eq!(count(db, &words_of("memory:m1")).await, 1);

    // m1 forgotten: the forget, then the row, then the digest, in one go.
    // A memory her log never had is no forget.
    let txn = db.begin().await.unwrap();
    let forgotten = super::memories::forget_in(&txn, OWNER, &["m1".into(), "m9".into()])
        .await
        .unwrap();
    assert_eq!(forgotten.len(), 1);
    txn.execute_unprepared("DELETE FROM agent_memories WHERE id = 'm1'")
        .await
        .unwrap();
    forgotten.let_go(&txn).await.unwrap();
    txn.commit().await.unwrap();
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let m1: Vec<&Row> = rows
        .iter()
        .filter(|row| row.object == "memory:m1")
        .collect();
    let forgets: Vec<&&Row> = m1.iter().filter(|row| row.kind == "forget").collect();
    assert_eq!(forgets.len(), 1);
    assert_eq!((forgets[0].author, forgets[0].epoch), (Author::Owner, None));
    assert!(
        m1.iter()
            .filter(|row| row.kind != "forget")
            .all(|row| row.forgotten)
    );
    assert_eq!(count(db, &words_of("memory:m1")).await, 0);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_her_state_rows WHERE object = 'memory:m1'"
        )
        .await,
        0
    );
    let after = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(after.memories), (0, 0, 0));
    assert!(
        !store::rows(db, OWNER, PERSONAL)
            .await
            .unwrap()
            .iter()
            .any(|row| row.object == "memory:m1" && row.kind == "memory.retire")
    );

    // Rolled back: no forget is left, and m2 is as it was.
    let txn = db.begin().await.unwrap();
    let rolled = super::memories::forget_in(&txn, OWNER, &["m2".into()])
        .await
        .unwrap();
    assert_eq!(rolled.len(), 1);
    txn.rollback().await.unwrap();
    assert!(
        !store::rows(db, OWNER, PERSONAL)
            .await
            .unwrap()
            .iter()
            .any(|row| row.object == "memory:m2" && (row.kind == "forget" || row.forgotten))
    );
    assert_eq!(count(db, &words_of("memory:m2")).await, 1);

    // m2 only retired: a retire, its words kept.
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'faded' WHERE id = 'm2'",
    )
    .await
    .unwrap();
    let retired = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(counts(retired.memories), (0, 1, 0));
    let mut m2: Vec<String> = store::rows(db, OWNER, PERSONAL)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.object == "memory:m2")
        .map(|row| row.kind)
        .collect();
    m2.sort();
    assert_eq!(m2, vec!["memory.retire", "memory.write"]);
    assert_eq!(count(db, &words_of("memory:m2")).await, 2);
    schema.drop().await;
}

/// Her memories the Mac wrote go into the site's table under their own id
/// (b2): written, then retired; and comparing on the site afterwards writes
/// none of it back.
#[tokio::test]
async fn her_memories_from_another_end_go_into_the_sites_table() {
    let Some(schema) = schema("her_log_memories_in").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    let mut mac = Side::new("dev_mac");
    let memory = |db: &DatabaseConnection| {
        let db = db.clone();
        async move {
            db.query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT content, venue, origin, concepts, invalid_reason, superseded_by \
                 FROM agent_memories WHERE id = 'tea'",
            ))
            .await
            .unwrap()
            .map(|row| {
                (
                    row.try_get::<String>("", "content").unwrap(),
                    row.try_get::<String>("", "venue").unwrap(),
                    row.try_get::<String>("", "origin").unwrap(),
                    row.try_get::<Value>("", "concepts").unwrap(),
                    row.try_get::<Option<String>>("", "invalid_reason").unwrap(),
                    row.try_get::<Option<String>>("", "superseded_by").unwrap(),
                )
            })
        }
    };
    let kept_as = |id: &'static str| {
        let db = db.clone();
        async move {
            db.query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                format!(
                    "SELECT m.source, m.speaker, c.cues FROM agent_memories m \
                     LEFT JOIN agent_memory_cues c ON c.memory_id = m.id WHERE m.id = '{id}'"
                ),
            ))
            .await
            .unwrap()
            .map(|row| {
                (
                    row.try_get::<String>("", "source").unwrap(),
                    row.try_get::<String>("", "speaker").unwrap(),
                    row.try_get::<Option<String>>("", "cues").unwrap(),
                )
            })
        }
    };
    // The site writes under `chat` itself (in a group, which her log never
    // keeps); the Mac's own word it has none of.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
         created_at, updated_at) VALUES ('here', {OWNER}, 'fact', '站点记下的', 'chat', \
         'group:telegram:-100', now(), now(), now())"
    ))
    .await
    .unwrap();
    mac.write_body(
        PERSONAL,
        "memory:tea",
        "memory.write",
        Author::Owner,
        Some(json!({
            "at": T0 / 1000, "kind": "preference", "text": "likes tea", "cues": ["tea"],
            "speaker": "her", "source": "mac_glance", "when": ["有人问喝什么时"],
        })),
        T0,
    );
    mac.write_body(
        PERSONAL,
        "memory:walk",
        "memory.write",
        Author::Owner,
        Some(json!({
            "at": T0 / 1000, "kind": "fact", "text": "walks after dinner",
            "speaker": "partner", "source": "chat",
        })),
        T0 + 1,
    );
    sync(db, &mut mac, PERSONAL, T0).await;
    assert_eq!(
        kept_as("tea").await,
        Some((
            crate::services::agent::memory::unified::SYNC_SOURCE.to_string(),
            "agent".to_string(),
            Some("有人问喝什么时".to_string())
        )),
        "a word the site has none of is one another end kept; when it comes to mind, kept"
    );
    assert_eq!(
        kept_as("walk").await,
        Some(("chat".to_string(), "user".to_string(), None))
    );
    let (content, venue, origin, concepts, why, _) = memory(db).await.expect("taken in");
    assert_eq!(
        (content.as_str(), venue.as_str(), origin.as_str()),
        ("likes tea", "private", "dev_mac")
    );
    assert_eq!(concepts, json!([{ "name": "tea", "aliases": [] }]));
    assert_eq!(why, None);
    let compared = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        compared.memories,
        super::memories::Compared::default(),
        "not written back"
    );

    mac.write_body(
        PERSONAL,
        "memory:tea",
        "memory.retire",
        Author::Owner,
        Some(json!({ "at": T0 / 1000 + 1, "why": "superseded", "by": "memory:green" })),
        T0 + MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    let (_, _, _, _, why, by) = memory(db).await.unwrap();
    assert_eq!(
        (why.as_deref(), by.as_deref()),
        (Some("superseded"), Some("green"))
    );
    let compared = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(compared.memories, super::memories::Compared::default());

    // A group's memory under the same id is the group's: a forget from the
    // owner's talk never takes it.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
         created_at, updated_at) VALUES ('grp', {OWNER}, 'fact', '群里说的', 'chat', \
         'group:telegram:-100', now(), now(), now())"
    ))
    .await
    .unwrap();
    mac.write_body(
        PERSONAL,
        "memory:grp",
        "memory.write",
        Author::Owner,
        Some(json!({ "at": T0 / 1000, "kind": "fact", "text": "on the Mac" })),
        T0 + 2 * MINUTE,
    );
    mac.write(
        PERSONAL,
        "memory:grp",
        "forget",
        Author::Owner,
        None,
        T0 + 3 * MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + 3 * MINUTE).await;
    let kept = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT content FROM agent_memories WHERE id = 'grp'",
        ))
        .await
        .unwrap()
        .map(|row| row.try_get::<String>("", "content").unwrap());
    assert_eq!(kept.as_deref(), Some("群里说的"));

    // One the site wrote, written again there by someone else's account of
    // it: the site keeps its own speaker and source, and its digest is of
    // what it keeps, so nothing goes back.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
         speaker, valid_from, created_at, updated_at) VALUES ('mine', {OWNER}, 'fact', \
         '站点记下的', 'chat', 'private', '[{OWNER}]'::jsonb, 'agent', now(), now(), now())"
    ))
    .await
    .unwrap();
    let written = super::state::sync(db, &root, OWNER).await.unwrap();
    // After the site's own row of it.
    let later = crate::clock::now_micros() + MINUTE;
    assert_eq!(written.memories.written, 1);
    mac.write_body(
        PERSONAL,
        "memory:mine",
        "memory.write",
        Author::Owner,
        Some(json!({
            "at": T0 / 1000, "kind": "fact", "text": "改过的",
            "speaker": "partner", "source": "mac_glance",
        })),
        later,
    );
    sync(db, &mut mac, PERSONAL, later).await;
    let taken = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT content FROM agent_memories WHERE id = 'mine'",
        ))
        .await
        .unwrap()
        .map(|row| row.try_get::<String>("", "content").unwrap());
    assert_eq!(taken.as_deref(), Some("改过的"), "taken in");
    assert_eq!(
        kept_as("mine").await,
        Some(("chat".to_string(), "agent".to_string(), None))
    );
    let compared = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        compared.memories,
        super::memories::Compared::default(),
        "not written back"
    );

    // Forgotten on the Mac after it was taken in here, and one the site
    // wrote itself: a forget is a row of its own, so each goes from the table
    // though its newest memory row was taken in or is the site's, and
    // comparing then writes no retire of it.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
         valid_from, created_at, updated_at) VALUES ('ours', {OWNER}, 'fact', '站点自己的', \
         'chat', 'private', '[{OWNER}]'::jsonb, now(), now(), now())"
    ))
    .await
    .unwrap();
    let ours = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(ours.memories.written, 1);
    let gone_at = crate::clock::now_micros() + 2 * MINUTE;
    sync(db, &mut mac, PERSONAL, gone_at).await;
    for (object, at) in [("memory:mine", gone_at), ("memory:ours", gone_at + 1)] {
        mac.write(PERSONAL, object, "forget", Author::Owner, None, at);
    }
    sync(db, &mut mac, PERSONAL, gone_at + 2).await;
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_memories WHERE id IN ('mine', 'ours')"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM agent_her_state_rows WHERE object IN ('memory:mine', 'memory:ours')"
        )
        .await,
        0
    );
    let after = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(after.memories, super::memories::Compared::default());
    schema.drop().await;
}

/// Her nodes the Mac wrote while her mind was there are kept on the site
/// (b2) as they came, folded into its heads, once each; and a forget of the
/// node there makes them stubs here.
#[tokio::test]
async fn her_nodes_from_another_end_are_kept_on_the_site() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_nodes_in").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    let node = myriad_nodes::node_id(PERSONAL, "minted:lamp").unwrap();
    let object = format!("node:{node}");
    mac.write_body(
        PERSONAL,
        &object,
        "node.created",
        Author::Her,
        Some(json!({
            "key": "minted:lamp", "kind": "task", "name": "a lamp",
            "saidBy": ["her"], "sync": "shared", "version": 1,
        })),
        T0,
    );
    mac.write(
        PERSONAL,
        &object,
        "node.span",
        Author::Her,
        Some("too bright"),
        T0 + 1,
    );
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    let count = |sql: &'static str| {
        let db = db.clone();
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
        count("SELECT COUNT(*) AS n FROM agent_node_rows WHERE origin = 'dev_mac' AND body <> ''")
            .await,
        2
    );
    assert_eq!(count("SELECT COUNT(*) AS n FROM agent_node_heads").await, 1);
    sync(db, &mut mac, PERSONAL, T0 + 2 * MINUTE).await;
    assert_eq!(
        count("SELECT COUNT(*) AS n FROM agent_node_rows").await,
        2,
        "once each"
    );

    // Forgotten there: no word of it kept here.
    mac.write(
        PERSONAL,
        &object,
        "forget",
        Author::Owner,
        None,
        T0 + 3 * MINUTE,
    );
    sync(db, &mut mac, PERSONAL, T0 + 3 * MINUTE).await;
    assert_eq!(count("SELECT COUNT(*) AS n FROM agent_node_rows").await, 3);
    assert_eq!(
        count("SELECT COUNT(*) AS n FROM agent_node_rows WHERE body <> ''").await,
        0
    );
    schema.drop().await;
}

/// Taking her nodes in failed: it is done again as the Mac next says what it
/// holds, the same as before or on another link, though nothing new came.
#[tokio::test]
async fn her_nodes_not_taken_in_are_as_the_same_vector_comes_again() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_nodes_again").await else {
        return;
    };
    let db = &schema.db;
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    let node = myriad_nodes::node_id(PERSONAL, "minted:lamp").unwrap();
    let object = format!("node:{node}");
    let here = "SELECT COUNT(*) FROM agent_node_rows WHERE body <> ''";
    let in_log = "SELECT COUNT(*) FROM agent_log_rows WHERE kind LIKE 'node.%'";
    let fails = |on: bool| {
        let (from, to) = match on {
            true => ("agent_node_heads", "agent_node_heads_away"),
            false => ("agent_node_heads_away", "agent_node_heads"),
        };
        format!("ALTER TABLE {from} RENAME TO {to}")
    };
    mac.write_body(
        PERSONAL,
        &object,
        "node.created",
        Author::Her,
        Some(json!({
            "key": "minted:lamp", "kind": "task", "name": "a lamp",
            "saidBy": ["her"], "sync": "shared", "version": 1,
        })),
        T0,
    );
    db.execute_unprepared(&fails(true)).await.unwrap();
    sync(db, &mut mac, PERSONAL, T0 + MINUTE).await;
    assert_eq!(count(db, in_log).await, 1);
    assert_eq!(count(db, here).await, 0);
    let before = mac.vector(PERSONAL);
    // It fails again, and is owed still.
    sync(db, &mut mac, PERSONAL, T0 + 2 * MINUTE).await;
    assert_eq!(count(db, here).await, 0);
    db.execute_unprepared(&fails(false)).await.unwrap();
    let after = mac.vector(PERSONAL);
    assert_eq!(after["vector"], before["vector"]);
    exchange(db, &mut mac, vec![after], T0 + 3 * MINUTE).await;
    assert_eq!(count(db, here).await, 1);

    // The link drops before it is done again.
    mac.write(
        PERSONAL,
        &object,
        "node.span",
        Author::Her,
        Some("too bright"),
        T0 + 4 * MINUTE,
    );
    db.execute_unprepared(&fails(true)).await.unwrap();
    sync(db, &mut mac, PERSONAL, T0 + 4 * MINUTE).await;
    db.execute_unprepared(&fails(false)).await.unwrap();
    assert_eq!(count(db, in_log).await, 2);
    assert_eq!(count(db, here).await, 1);
    mac.link = relay::Session::new(relay::peer_abi(&["log2".to_string()]));
    sync(db, &mut mac, PERSONAL, T0 + 5 * MINUTE).await;
    assert_eq!(count(db, here).await, 2);
    schema.drop().await;
}

/// Owed on every link, until one goes through and after one that does not.
#[test]
fn a_taking_in_is_owed_until_one_goes_through() {
    let mut rounds = super::rounds::Rounds::default();
    assert!(!rounds.taken_in());
    rounds.note_taken_in(true);
    assert!(rounds.taken_in());
    rounds.note_taken_in(false);
    assert!(!rounds.taken_in());
}

/// With no link: all of it up to there, and neither end may send any.
#[test]
fn what_no_end_may_send_any_more_is_through() {
    let over = super::rounds::Rounds::over(BTreeSet::from(["dev_b".to_string()]));
    let held = Vector::from([("dev_a".to_string(), 3), ("dev_b".to_string(), 3)]);
    assert!(over.through(PERSONAL, &held, "dev_a", 3, "dev_a"));
    assert!(over.through(PERSONAL, &held, super::NODE, 3, "dev_b"));
    assert!(!over.through(PERSONAL, &held, "dev_b", 3, "dev_a"));
    assert!(!over.through(PERSONAL, &held, "dev_a", 3, "dev_b"));
    // Past a gap it may come yet, by another id.
    assert!(!over.through(PERSONAL, &held, "dev_a", 4, "dev_a"));
}

/// Her records the Mac wrote while her mind was there go into the site's
/// tables (b1): a new one is added, a changed one written over, one gone
/// there (deleted) goes here, and so does one the owner had her forget; and
/// comparing afterwards writes none of it back.
#[tokio::test]
async fn her_records_from_another_end_go_into_the_sites_tables() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_state_in").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    for (id, content) in [
        ("d1", "一起看了雨"),
        ("d2", "说到了猫"),
        ("d3", "忘掉的那天"),
    ] {
        db.execute_unprepared(&format!(
            "INSERT INTO agent_diary (id, user_id, content, source, created_at) \
             VALUES ('{id}', {OWNER}, '{content}', 'chat', now())"
        ))
        .await
        .unwrap();
    }
    super::state::sync(db, &root, OWNER).await.unwrap();

    let mut mac = Side::new("dev_mac");
    let now = super::now();
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], now).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    let diary = |id: &str, content: &str| {
        json!({
            "at": now / 1000,
            "format": myriad_persona_sync::FORMAT_VERSION,
            "kind": "diary",
            "id": id,
            "state": "live",
            "body": { "content": content, "source": "chat", "createdAt": now, "subject": "owner" },
        })
    };
    mac.write_body(
        PERSONAL,
        "state:diary:d9",
        "state.write",
        Author::Her,
        Some(diary("d9", "在 Mac 上记的")),
        now + 1,
    );
    mac.write_body(
        PERSONAL,
        "state:diary:d1",
        "state.write",
        Author::Her,
        Some(diary("d1", "一起看了大雨")),
        now + 2,
    );
    mac.write_body(
        PERSONAL,
        "state:diary:d2",
        "state.write",
        Author::Her,
        Some(json!({
            "at": now / 1000,
            "format": myriad_persona_sync::FORMAT_VERSION,
            "kind": "diary",
            "id": "d2",
            "state": "deleted",
            "body": null,
        })),
        now + 3,
    );
    mac.write(
        PERSONAL,
        "state:diary:d3",
        "forget",
        Author::Owner,
        None,
        now + 3,
    );
    sync(db, &mut mac, PERSONAL, now + 4).await;

    let mut diary_now: Vec<(String, String)> = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            format!("SELECT id, content FROM agent_diary WHERE user_id = {OWNER}"),
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            (
                row.try_get("", "id").unwrap(),
                row.try_get("", "content").unwrap(),
            )
        })
        .collect();
    diary_now.sort();
    assert_eq!(
        diary_now,
        vec![
            ("d1".into(), "一起看了大雨".into()),
            ("d9".into(), "在 Mac 上记的".into()),
        ]
    );

    // Her mind back here: nothing of it is written back.
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_back"),
        json!({ "epoch": mac.epoch, "through": { PERSONAL: 4 } }),
    );
    exchange(db, &mut mac, vec![yielded], now + 5).await;
    assert!(
        lease::current(db).await.unwrap().held_by(NODE),
        "her mind is on the site again"
    );
    let after = super::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!((after.written, after.gone), (0, 0));
    schema.drop().await;
}

/// A record from another end whose picture the site does not have waits
/// for it (b1, `assets`): it is taken in once the picture is here, under the
/// site's url for it. A picture put that is not the bytes its id names is
/// refused.
#[tokio::test]
async fn a_record_waits_for_its_picture() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_state_asset").await else {
        return;
    };
    let db = &schema.db;
    let root = root();
    let picture = b"a sticker's bytes".to_vec();
    let id = myriad_persona_sync::canonical::sha256_hex(&picture);

    let mut mac = Side::new("dev_mac");
    let now = super::now();
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], now).await;
    assert!(mac.epoch.is_some(), "her mind is on the Mac");
    mac.write_body(
        OWN,
        "state:sticker:stk_rain",
        "state.write",
        Author::Her,
        Some(json!({
            "at": now / 1000,
            "format": myriad_persona_sync::FORMAT_VERSION,
            "kind": "sticker",
            "id": "stk_rain",
            "state": "live",
            // In its one form, as the core reads it.
            "body": myriad_persona_sync::entity::check_body(
                myriad_persona_sync::Kind::Sticker,
                myriad_persona_sync::State::Live,
                "stk_rain",
                json!({
                    "picture": "撑伞",
                    "meaning": "下雨了",
                    "identity": "her",
                    "createdAt": now,
                    "image": { "id": id, "type": "image", "bytes": picture.len(), "mediaType": "image/png" },
                }),
            )
            .unwrap(),
        })),
        now + 1,
    );
    sync(db, &mut mac, OWN, now + 2).await;
    let rows = store::rows(db, OWNER, OWN).await.unwrap();
    let held: Vec<&Row> = rows
        .iter()
        .filter(|row| row.object == "state:sticker:stk_rain")
        .collect();
    assert_eq!(held.len(), 1, "the server holds the Mac's row");
    let bodies = store::bodies(db, &root, OWNER, OWN, &held).await.unwrap();
    assert_eq!(bodies.len(), 1, "and its body");
    let sticker = || async {
        db.query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT asset_id FROM merope_stickers WHERE id = 'stk_rain'",
        ))
        .await
        .unwrap()
        .map(|row| row.try_get::<String>("", "asset_id").unwrap())
    };
    assert_eq!(sticker().await, None, "it waits for its picture");

    let wrong = super::assets::put(db, OWNER, &id, None, b"other bytes".to_vec()).await;
    assert!(matches!(wrong, Err(super::Error::Refused(_))));

    // The picture is here (as `assets::put` keeps it, in the owner's media).
    db.execute_unprepared(&format!(
        "INSERT INTO media_assets (kind, url, mime, checksum_sha256, state, scope, owner_user_id) \
         VALUES ('image', '/media/her/rain.png', 'image/png', '{id}', 'ready', 'user', {OWNER})"
    ))
    .await
    .unwrap();
    assert_eq!(super::state::take_in(db, &root, OWNER).await.unwrap(), 1);
    assert_eq!(sticker().await.as_deref(), Some("/media/her/rain.png"));
    assert_eq!(super::state::take_in(db, &root, OWNER).await.unwrap(), 0);
    schema.drop().await;
}

/// A link's side is of the highest log ABI its hello listed, so a side that
/// listed log4 is sent card rows and one that stopped at log3 is not.
#[test]
fn a_side_is_of_the_highest_log_abi_it_listed() {
    let of = |listed: &[&str]| {
        relay::peer_abi(&listed.iter().map(|c| c.to_string()).collect::<Vec<_>>())
    };
    assert_eq!(of(&["log2", "log4", "log3"]), 4);
    assert_eq!(of(&["nodes", "log3", "log2"]), 3);
    assert_eq!(of(&["log2"]), 2);
    assert_eq!(of(&["nodes", "logs", "log1"]), 1);
    assert_eq!(of(&[]), 1);
}

/// Her cards in her log: a version goes in only once every side reads
/// log4, under the site's own name for that version (hers when her view is
/// on it, else the program's); an answer given here goes in as the owner's;
/// an answer written on the Mac is an answer here, kept once; a card
/// forgotten here is forgotten in her log.
#[tokio::test]
async fn her_cards_go_into_her_log_and_answers_from_the_mac_count_here() {
    use crate::services::agent::merope::cards;
    use myriad_persona_log::payloads::{CardAction, CardFact, CardVersion, CardView};
    let Some(schema) = schema("her_log_cards").await else {
        return;
    };
    let db = &schema.db;
    super::test_settings::set(on());
    super::keys::test_root::use_here(root());
    db.execute_unprepared(&format!(
        "INSERT INTO agent_sync_devices (id, user_id, name, token_hash, token_hint, created_at) \
         VALUES ('dev_mac', {OWNER}, 'Mac', 'h', 'x', NOW())"
    ))
    .await
    .unwrap();
    let card = |task: &str, title: &str, view: Option<&str>| {
        let subject = format!("node:{task}");
        CardVersion {
            at: T0 / 1000,
            id: myriad_nodes::cards::card_id("agents", "decide", &subject).unwrap(),
            kind: "decide".into(),
            scene: "agents".into(),
            subject: Some(subject),
            title: title.into(),
            state: None,
            facts: vec![CardFact {
                text: "Session: Split the store".into(),
                reference: None,
            }],
            view: view.map(|text| CardView {
                text: text.into(),
                because: Vec::new(),
                leans: None,
            }),
            actions: [("agree", "照这样"), ("open", "打开")]
                .iter()
                .map(|(id, label)| CardAction {
                    id: (*id).into(),
                    label: (*label).into(),
                    effects: Vec::new(),
                    undo: None,
                    icon: None,
                })
                .collect(),
            idle: None,
        }
    };
    let card_rows = "SELECT count(*) FROM agent_log_rows WHERE kind LIKE 'card.%'";

    // A side still on log3: the card stays on the site.
    relay::remember_side(db, OWNER, "dev_mac", 3).await.unwrap();
    let first = card("n_task_1", "推送吗", None);
    cards::put(db, OWNER, first.clone()).await.unwrap();
    assert_eq!(count(db, card_rows).await, 0);
    let unlogged = cards::now(db, OWNER, &first.id).await.unwrap().unwrap();
    cards::answer(db, OWNER, &first.id, &unlogged.version, "agree")
        .await
        .unwrap();
    assert_eq!(count(db, card_rows).await, 0);

    // Every side reads log4: the program's card, under the site's name.
    relay::remember_side(db, OWNER, "dev_mac", 4).await.unwrap();
    let second = card("n_task_2", "推到哪个分支", None);
    cards::put(db, OWNER, second.clone()).await.unwrap();
    let now = cards::now(db, OWNER, &second.id).await.unwrap().unwrap();
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let version = rows.iter().find(|row| row.kind == "card.version").unwrap();
    assert_eq!(version.id, now.version);
    assert_eq!(version.author, Author::Rule);
    assert_eq!(version.object, format!("card:{}", second.id));
    // Answered here: the owner's row, on that version.
    cards::answer(db, OWNER, &second.id, &now.version, "agree")
        .await
        .unwrap();
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let answered = rows.iter().find(|row| row.kind == "card.answered").unwrap();
    assert_eq!(answered.author, Author::Owner);
    let held: Vec<&Row> = vec![answered];
    let bodies = store::bodies(db, &root(), OWNER, PERSONAL, &held)
        .await
        .unwrap();
    assert_eq!(bodies[&answered.id]["version"], json!(now.version));
    assert_eq!(bodies[&answered.id]["action"], json!("agree"));

    // Her card (her view on it) is hers.
    let third = card("n_task_3", "下一步做什么", Some("我倾向先等测试跑完"));
    cards::put(db, OWNER, third.clone()).await.unwrap();
    let asked = cards::now(db, OWNER, &third.id).await.unwrap().unwrap();
    assert!(asked.waiting);
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let hers = rows.iter().find(|row| row.id == asked.version).unwrap();
    assert_eq!(hers.author, Author::Her);

    // Answered on the Mac: an answer here too, once however often it comes.
    // The server's rows are of its own clock: the Mac's is the same.
    let now = crate::clock::now_micros();
    let mut mac = Side::new("dev_mac");
    mac.link = relay::Session::new(relay::peer_abi(&["log4".to_string()]));
    mac.server_abi = super::cards::READS;
    let body = json!({ "at": now / 1000, "action": "agree", "version": asked.version });
    mac.write_body(
        PERSONAL,
        &format!("card:{}", third.id),
        "card.answered",
        Author::Owner,
        Some(body),
        now,
    );
    sync(db, &mut mac, PERSONAL, now + MINUTE).await;
    let theirs = super::cards::theirs(db, &root(), OWNER).await.unwrap();
    assert_eq!(theirs.len(), 1, "{:?}", store::rows(db, OWNER, PERSONAL).await.unwrap());
    let after = cards::now(db, OWNER, &third.id).await.unwrap().unwrap();
    assert!(!after.waiting);
    assert_eq!(after.answered.as_ref().unwrap().action, "agree");
    assert_eq!(super::cards::fold(db, &root(), OWNER).await.unwrap(), 0);
    // Not written back: the only answer to it in the log is the Mac's.
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    assert_eq!(
        rows.iter()
            .filter(|row| row.kind == "card.answered"
                && row.object == format!("card:{}", third.id))
            .count(),
        1
    );

    // A card that says what happens with no answer: a core of ABI 4 would
    // get no row at all while it is to go, so it stays on the site until
    // every side reads log6. A plain one still goes.
    let mut idle = card("n_task_4", "先发哪一篇", None);
    idle.idle = Some("没有回答就先发短的那篇".into());
    let logged = async |id: &str| {
        let object = format!("card:{id}");
        store::rows(db, OWNER, PERSONAL)
            .await
            .unwrap()
            .iter()
            .filter(|row| row.kind == "card.version" && row.object == object)
            .count()
    };
    cards::put(db, OWNER, idle.clone()).await.unwrap();
    assert_eq!(logged(&idle.id).await, 0);
    let plain = card("n_task_5", "要不要配图", None);
    cards::put(db, OWNER, plain.clone()).await.unwrap();
    assert_eq!(logged(&plain.id).await, 1);
    relay::remember_side(db, OWNER, "dev_mac", super::cards::READS_MORE)
        .await
        .unwrap();
    idle.title = "先发哪一篇好".into();
    cards::put(db, OWNER, idle.clone()).await.unwrap();
    assert_eq!(logged(&idle.id).await, 1);

    // Forgotten here: forgotten in her log.
    cards::forget_about(db, OWNER, &["node:n_task_2".to_string()])
        .await
        .unwrap();
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    assert!(
        rows.iter()
            .filter(|row| row.object == format!("card:{}", second.id))
            .all(|row| row.forgotten || row.kind == "forget"),
        "{rows:?}"
    );
    schema.drop().await;
}

/// A frame from `side` taken at `now`, what the server answers dropped: a
/// Mac that never takes what it is sent back (a first-sync link it does
/// not fetch, rows it does not apply).
async fn told(db: &DatabaseConnection, side: &mut Side, frame: Value, now: i64) {
    let device = side.id.clone();
    relay::take(
        db,
        &root(),
        &on(),
        side.user,
        &device,
        Core::Pc,
        &mut side.link,
        &frame,
        now,
    )
    .await
    .unwrap();
}

/// `side`'s `log.vector` of `audience` saying it holds `vector`.
fn holding(side: &mut Side, audience: &str, vector: Value) -> Value {
    side.frame(
        "log.vector",
        None,
        json!({ "audience": audience, "vector": vector }),
    )
}

/// The server writes `lines` of hers in the partner's talk, then the Mac
/// asks for her mind and is handed it. The Mac, and how far into the
/// partner's talk it was handed her (`through`).
async fn handed_to_the_mac(db: &DatabaseConnection, lines: i64) -> (Side, u64) {
    super::pen::reset_for_test();
    settled(db).await;
    let owner = owner(db).await;
    for line in 0..lines {
        store::write_hers(
            db,
            &root(),
            &owner,
            PERSONAL,
            None,
            &format!("speech:web{line}"),
            "speech.said",
            &said("我在网页这边。", line),
        )
        .await
        .unwrap();
    }
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    told(db, &mut mac, ask, T0).await;
    let standing = lease::standing(db).await.unwrap().unwrap();
    assert!(standing.held_by("dev_mac"));
    let through = standing.through.expect("handed with what the server wrote")[PERSONAL];
    assert!(through >= lines as u64);
    (mac, through)
}

/// Who holds her lease now.
async fn holder_now(db: &DatabaseConnection) -> String {
    lease::standing(db)
        .await
        .unwrap()
        .and_then(|grant| grant.holder)
        .unwrap_or_default()
}

/// The check for a holder that never caught up, at `now`.
async fn taken_back(db: &DatabaseConnection, now: i64) -> Option<Grant> {
    super::stuck::check(db, &on(), now).await.unwrap()
}

/// The Mac holds her mind but never takes the server's rows: it stays
/// connected, saying it has none of them. Five minutes after with no step
/// forward the server takes her back by a force: she thinks here again.
/// Still behind, the Mac asking for a talk is not handed her again.
#[tokio::test]
async fn a_holder_that_never_catches_up_gives_her_back_after_five_minutes() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_stuck_back").await else {
        return;
    };
    let db = &schema.db;
    let (mut mac, _) = handed_to_the_mac(db, 2).await;
    assert!(super::pen::think().is_none());
    let none = holding(&mut mac, PERSONAL, json!({}));
    told(db, &mut mac, none, T0).await;
    assert!(super::stuck::held_back("dev_mac"));
    let same = holding(&mut mac, PERSONAL, json!({}));
    told(db, &mut mac, same, T0 + 3 * MINUTE).await;
    let after = T0 + super::stuck::AFTER_MICROS;
    assert_eq!(taken_back(db, after - 1).await, None);
    assert_eq!(holder_now(db).await, "dev_mac");

    let grant = taken_back(db, after).await.expect("taken back");
    assert_eq!(
        (grant.holder.as_deref(), grant.how),
        (Some(NODE), myriad_persona_log::How::Force)
    );
    assert_eq!(super::pen::current(), super::pen::Pen::Here);
    assert!(super::pen::think().is_some());

    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    told(db, &mut mac, ask, after + MINUTE).await;
    assert_eq!(holder_now(db).await, NODE);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// The Mac is slow but takes the server's rows: each vector a step forward
/// starts the five minutes again, and it keeps her.
#[tokio::test]
async fn a_holder_still_catching_up_keeps_her() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_stuck_moving").await else {
        return;
    };
    let db = &schema.db;
    let (mut mac, through) = handed_to_the_mac(db, 3).await;
    assert!(through >= 3);
    let none = holding(&mut mac, PERSONAL, json!({}));
    told(db, &mut mac, none, T0).await;
    let one = holding(&mut mac, PERSONAL, json!({ NODE: 1 }));
    told(db, &mut mac, one, T0 + 4 * MINUTE).await;
    for at in [T0 + 5 * MINUTE, T0 + 8 * MINUTE] {
        assert_eq!(taken_back(db, at).await, None);
    }
    let two = holding(&mut mac, PERSONAL, json!({ NODE: 2 }));
    told(db, &mut mac, two, T0 + 8 * MINUTE).await;
    assert_eq!(taken_back(db, T0 + 12 * MINUTE).await, None);
    assert!(super::stuck::held_back("dev_mac"));
    assert_eq!(holder_now(db).await, "dev_mac");
    super::pen::reset_for_test();
    schema.drop().await;
}

/// Once the Mac's vector covers what it was handed, the mark is gone: no
/// take-back however long after.
#[tokio::test]
async fn a_holder_that_caught_up_is_no_longer_marked() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_stuck_caught_up").await else {
        return;
    };
    let db = &schema.db;
    let (mut mac, through) = handed_to_the_mac(db, 2).await;
    let none = holding(&mut mac, PERSONAL, json!({}));
    told(db, &mut mac, none, T0).await;
    assert!(super::stuck::held_back("dev_mac"));
    let all = holding(&mut mac, PERSONAL, json!({ NODE: through }));
    told(db, &mut mac, all, T0 + MINUTE).await;
    assert!(!super::stuck::held_back("dev_mac"));
    assert_eq!(taken_back(db, T0 + 30 * MINUTE).await, None);
    assert_eq!(holder_now(db).await, "dev_mac");
    super::pen::reset_for_test();
    schema.drop().await;
}

/// As on 11-14 19:06: the Mac, starting over empty, says it has nothing
/// while the server still holds her, is handed her a moment later, and
/// never says anything again (it waits for a download it cannot fetch).
/// The server reads it from the vector it had: five minutes after it first
/// looks with the Mac holding her, she is taken back.
#[tokio::test]
async fn a_holder_silent_since_before_the_grant_gives_her_back_too() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_stuck_silent").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let owner = owner(db).await;
    for line in 0..2 {
        store::write_hers(
            db,
            &root(),
            &owner,
            PERSONAL,
            None,
            &format!("speech:web{line}"),
            "speech.said",
            &said("我在网页这边。", line),
        )
        .await
        .unwrap();
    }
    let mut mac = Side::new("dev_mac");
    let none = holding(&mut mac, PERSONAL, json!({}));
    told(db, &mut mac, none, T0).await;
    assert!(!super::stuck::held_back("dev_mac"));
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    told(db, &mut mac, ask, T0 + 1).await;
    assert_eq!(holder_now(db).await, "dev_mac");

    let first = T0 + 15_000_000;
    assert_eq!(taken_back(db, first).await, None);
    assert!(super::stuck::held_back("dev_mac"));
    let after = first + super::stuck::AFTER_MICROS;
    assert_eq!(taken_back(db, after - 1).await, None);
    let grant = taken_back(db, after).await.expect("taken back");
    assert_eq!(
        (grant.holder.as_deref(), grant.how),
        (Some(NODE), myriad_persona_log::How::Force)
    );
    assert_eq!(super::pen::current(), super::pen::Pen::Here);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// A Mac the server has heard no vector from is not judged: no take-back
/// however long it holds her.
#[tokio::test]
async fn a_holder_never_heard_from_is_not_taken_back() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_stuck_unheard").await else {
        return;
    };
    let db = &schema.db;
    let (_mac, _) = handed_to_the_mac(db, 2).await;
    assert_eq!(taken_back(db, T0 + 30 * MINUTE).await, None);
    assert_eq!(holder_now(db).await, "dev_mac");
    super::pen::reset_for_test();
    schema.drop().await;
}

/// An empty host core with more than [`relay::FULL_AFTER_ROWS`] rows to take
/// asks with an empty vector: what it gets back, by frame type.
async fn first_sync_answer(db: &DatabaseConnection, session: relay::Session) -> Vec<&'static str> {
    let mut mac = Side::new("dev_new_mac");
    mac.link = session;
    let frame = holding(&mut mac, PERSONAL, json!({}));
    let device = mac.id.clone();
    relay::take(
        db,
        &root(),
        &on(),
        mac.user,
        &device,
        Core::Pc,
        &mut mac.link,
        &frame,
        T0,
    )
    .await
    .unwrap()
    .iter()
    .map(|out| out.t)
    .collect()
}

/// The download link goes only to a core whose hello listed `log.full`;
/// one that did not gets the rows over the link, so a core that cannot
/// download still catches up.
#[tokio::test]
async fn a_first_full_sync_link_goes_only_to_a_core_that_downloads() {
    let Some(schema) = schema("her_log_full_capability").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let owner = owner(db).await;
    for line in 0..=relay::FULL_AFTER_ROWS as i64 {
        store::write_hers(
            db,
            &root(),
            &owner,
            PERSONAL,
            None,
            &format!("speech:full{line}"),
            "speech.said",
            &said("我在网页这边。", line),
        )
        .await
        .unwrap();
    }
    let listed = relay::Session::of(&["log2".to_string(), relay::FULL.to_string()]);
    // Each answer ends with the server's own vector.
    assert_eq!(
        first_sync_answer(db, listed).await,
        vec!["log.full", "log.vector"]
    );
    let unlisted = relay::Session::of(&["log2".to_string()]);
    let frames = first_sync_answer(db, unlisted).await;
    let (last, rows) = frames.split_last().unwrap();
    assert_eq!(*last, "log.vector");
    assert!(
        !rows.is_empty() && rows.iter().all(|t| *t == "log.rows"),
        "{frames:?}"
    );
    schema.drop().await;
}

/// As in run-6 on 11-15: the Mac, handed her with two audiences, says its
/// vector of one before it has said anything of the other. The other is
/// still what it was handed and none of it held: the mark keeps it, and is
/// gone only once both are covered.
#[test]
fn a_holder_is_marked_short_of_an_audience_it_has_said_nothing_of() {
    let device = "dev_order";
    let grant = Grant {
        epoch: 10,
        holder: Some(device.to_string()),
        issued: myriad_persona_log::clock::next(None, T0, 0, NODE).unwrap(),
        how: myriad_persona_log::How::Handover,
        from: Some(NODE.to_string()),
        through: Some(BTreeMap::from([
            (OWN.to_string(), 2),
            (PERSONAL.to_string(), 3),
        ])),
        moving: None,
    };
    let at = |count: u64| Vector::from([(NODE.to_string(), count)]);
    super::stuck::heard(device, Some(&grant), PERSONAL, &Vector::new(), T0);
    assert!(super::stuck::held_back(device));
    super::stuck::heard(device, Some(&grant), PERSONAL, &at(3), T0 + 1);
    assert!(
        super::stuck::held_back(device),
        "nothing heard of own: is none of it"
    );
    super::stuck::heard(device, Some(&grant), OWN, &at(1), T0 + 2);
    assert!(super::stuck::held_back(device), "own: is one short");
    super::stuck::heard(device, Some(&grant), OWN, &at(2), T0 + 3);
    assert!(!super::stuck::held_back(device));
}

/// As in the rehearsal on 11-15: the grant went out on a link the Mac was
/// closing as it opened another, and only `lease.epoch` reached it. It asks
/// again, holding her by the server's history but with no grant in hand:
/// it is sent the same grant again, and nothing moves.
#[tokio::test]
async fn her_holder_asking_again_is_sent_its_grant_again() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_grant_again").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let mut mac = Side::new("dev_mac");
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], T0).await;
    let epoch = mac.epoch.expect("her mind is on the Mac");
    let grants = lease::history(db).await.unwrap().len();
    // The grant never came.
    mac.epoch = None;
    let again = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![again], T0 + MINUTE).await;
    assert_eq!(mac.epoch, Some(epoch));
    assert_eq!(lease::history(db).await.unwrap().len(), grants);
    assert_eq!(holder_now(db).await, "dev_mac");
    super::pen::reset_for_test();
    schema.drop().await;
}

/// What a holder that gave her back promised and had not sent yet still
/// comes in whole when it comes late, after the server stopped waiting for
/// it and wrote her rows at its own, higher epoch: a row written before the
/// handover (its clock before the server's rows) and one written after it
/// (its clock later). Neither is refused for its epoch nor kept as a stub,
/// the Mac's count fills, and she stays on the server.
#[tokio::test]
async fn rows_promised_at_a_handover_come_in_whole_when_late() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_late_promised").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], base).await;
    let held = mac.epoch.expect("her mind is on the Mac");
    let first = mac.write_body(
        PERSONAL,
        "speech:m1",
        "speech.said",
        Author::Her,
        Some(said("我在 Mac 这边。", base / 1000)),
        base,
    );
    let frame = mac.rows_frame(PERSONAL, vec![first]);
    told(db, &mut mac, frame, base).await;
    // Written before it gave her back, not sent.
    let before = mac.write_body(
        PERSONAL,
        "speech:m2",
        "speech.said",
        Author::Her,
        Some(said("先睡了", base / 1000)),
        base + 1,
    );
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_late"),
        json!({ "epoch": held, "through": { PERSONAL: 2 } }),
    );
    exchange(db, &mut mac, vec![yielded], base + 2).await;
    assert!(matches!(
        super::pen::current(),
        super::pen::Pen::CatchingUp { .. }
    ));
    // Nothing comes: the server stops waiting, and writes her rows at its
    // own epoch before the Mac's come.
    let settings = on();
    let given_up = granted_at(db).await + super::pen::CATCH_UP_WAIT_MICROS;
    assert_eq!(
        super::pen::settle_for_at(db, &settings, Some(OWNER), given_up)
            .await
            .unwrap(),
        super::pen::Pen::Here
    );
    let owner = owner(db).await;
    let site = store::write_hers(
        db,
        &root(),
        &owner,
        PERSONAL,
        None,
        "speech:web1",
        "speech.said",
        &said("我在网页这边。", base / 1000),
    )
    .await
    .unwrap();
    assert!(site.epoch.is_some_and(|epoch| epoch > held));
    // And one the Mac wrote after it had given her back, at its old epoch.
    mac.epoch = Some(held);
    let after = mac.write_body(
        PERSONAL,
        "speech:m3",
        "speech.said",
        Author::Her,
        Some(said("还没睡着", base / 1000)),
        site.hlc.wall_ms as i64 * 1000 + 1_000,
    );
    assert!(before.hlc < site.hlc && site.hlc < after.hlc);
    let frame = mac.rows_frame(PERSONAL, vec![before.clone(), after.clone()]);
    let logged = Logged::start();
    told(db, &mut mac, frame, after.hlc.wall_ms as i64 * 1000).await;
    // Both taken, and the one written after the handover counted: one line
    // for the batch, counts only.
    let lines = logged.lines("a batch of her log was taken");
    assert_eq!(lines.len(), 1, "{lines:?}");
    for field in [
        "rows=2",
        "added=2",
        "after_handover=1",
        "not_holder=0",
        "audience=\"personal\"",
    ] {
        assert!(lines[0].contains(field), "{field} in {}", lines[0]);
    }
    assert!(!lines[0].contains("还没睡着") && !lines[0].contains(PARTNER));
    drop(logged);

    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    for late in [&before, &after] {
        let row = rows.iter().find(|row| row.id == late.id).expect("taken");
        assert!(!row.forgotten, "{} whole", late.object);
        assert_eq!(row.epoch, Some(held));
    }
    let bodies = count(
        db,
        &format!(
            "SELECT COUNT(*) FROM agent_log_payloads WHERE row_id IN ('{}', '{}')",
            before.id, after.id
        ),
    )
    .await;
    assert_eq!(bodies, 2);
    let holdings = vector::holdings(&rows).unwrap();
    assert_eq!(holdings.vector.get("dev_mac"), Some(&3));
    assert!(holdings.beyond.is_empty(), "{:?}", holdings.beyond);
    assert_eq!(super::pen::current(), super::pen::Pen::Here);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// What this thread logs while it lives, as text: a test's frames are
/// taken on its own thread (a current-thread runtime).
struct Logged {
    buffer: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    _guard: tracing::subscriber::DefaultGuard,
}

impl Logged {
    fn start() -> Self {
        #[derive(Clone)]
        struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer(Default::default());
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .finish();
        Self {
            buffer: buffer.0,
            _guard: tracing::subscriber::set_default(subscriber),
        }
    }

    /// The lines with `message` in them.
    fn lines(&self, message: &str) -> Vec<String> {
        String::from_utf8(self.buffer.lock().unwrap().clone())
            .unwrap()
            .lines()
            .filter(|line| line.contains(message))
            .map(str::to_string)
            .collect()
    }
}

/// A frame the server answers with an error is logged, once, with its type
/// and the code: never what it carried. Rows it would not read and rows of
/// a side that does not hold her look the same on the wire as none.
#[tokio::test]
async fn a_frame_answered_with_an_error_is_logged_without_what_it_carried() {
    let Some(schema) = schema("her_log_refusal_logged").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    let device = mac.id.clone();
    let unread = mac.frame(
        "log.rows",
        None,
        json!({ "audience": PERSONAL, "rows": "她说的一句秘密" }),
    );
    let logged = Logged::start();
    let outs = relay::take(
        db,
        &root(),
        &on(),
        mac.user,
        &device,
        Core::Pc,
        &mut mac.link,
        &unread,
        base,
    )
    .await
    .unwrap();
    assert!(outs.iter().any(|out| out.t == "error"), "{outs:?}");
    let lines = logged.lines("a frame was answered with an error");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("t=\"log.rows\""), "{}", lines[0]);
    assert!(lines[0].contains("code=\""), "{}", lines[0]);
    assert!(lines[0].contains(&device), "{}", lines[0]);
    assert!(!lines[0].contains("秘密"), "{}", lines[0]);
    // A frame taken is not.
    let vector = mac.vector(PERSONAL);
    relay::take(
        db,
        &root(),
        &on(),
        mac.user,
        &device,
        Core::Pc,
        &mut mac.link,
        &vector,
        base,
    )
    .await
    .unwrap();
    assert_eq!(logged.lines("a frame was answered with an error").len(), 1);
    drop(logged);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// When the standing grant was kept, the server's clock in microseconds.
async fn granted_at(db: &DatabaseConnection) -> i64 {
    count(
        db,
        "SELECT (EXTRACT(EPOCH FROM created_at) * 1000000)::BIGINT FROM agent_lease_grants \
         ORDER BY epoch DESC LIMIT 1",
    )
    .await
}

/// Sets when the server took row `id`, the server's clock in microseconds.
async fn received_at(db: &DatabaseConnection, id: &str, micros: i64) {
    db.execute_unprepared(&format!(
        "UPDATE agent_log_rows SET received_at = to_timestamp({micros}::double precision / 1000000) \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
}

/// The Mac gives her back saying it wrote four lines here, and sends one of
/// the three it had not: each that lands starts the wait again, what the
/// owner says on the Mac after does not, and with nothing more for two
/// minutes she thinks on the server without the rest. A line that comes
/// later still comes in whole, and she stays here, after a restart too.
#[tokio::test]
async fn a_catch_up_that_stops_going_forward_ends_after_two_minutes() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_catch_up_ends").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], base).await;
    let held = mac.epoch.expect("her mind is on the Mac");
    let mut lines = Vec::new();
    for (line, text) in ["我在 Mac 这边。", "先睡了", "还没睡着", "晚安"]
        .into_iter()
        .enumerate()
    {
        lines.push(mac.write_body(
            PERSONAL,
            &format!("speech:m{line}"),
            "speech.said",
            Author::Her,
            Some(said(text, base / 1000)),
            base + line as i64,
        ));
    }
    let frame = mac.rows_frame(PERSONAL, vec![lines[0].clone()]);
    told(db, &mut mac, frame, base).await;
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_short"),
        json!({ "epoch": held, "through": { PERSONAL: 4 } }),
    );
    exchange(db, &mut mac, vec![yielded], base + 10).await;
    let granted = granted_at(db).await;
    let owner = Some(OWNER);
    let settings = on();
    let at = |micros: i64| super::pen::settle_for_at(db, &settings, owner, micros);
    let waiting = |pen: &super::pen::Pen| matches!(pen, super::pen::Pen::CatchingUp { .. });
    assert!(waiting(&at(granted + MINUTE).await.unwrap()));
    assert!(super::pen::think().is_none());

    // The second line lands 90 seconds after the grant; the owner says
    // something on the Mac a minute after that, past what it promised.
    let frame = mac.rows_frame(PERSONAL, vec![lines[1].clone()]);
    told(db, &mut mac, frame, super::now()).await;
    received_at(db, &lines[1].id, granted + 90_000_000).await;
    let said_after = mac.write_body(
        PERSONAL,
        "persona:mood",
        "persona.field",
        Author::Owner,
        Some(json!("困")),
        base + 20,
    );
    let frame = mac.rows_frame(PERSONAL, vec![said_after.clone()]);
    told(db, &mut mac, frame, super::now()).await;
    received_at(db, &said_after.id, granted + 150_000_000).await;
    // Two and a half minutes after the grant, one after that line: still.
    assert!(waiting(&at(granted + 150_000_000).await.unwrap()));
    let given_up = granted + 90_000_000 + super::pen::CATCH_UP_WAIT_MICROS;
    assert!(waiting(&at(given_up - 1).await.unwrap()));
    assert_eq!(at(given_up).await.unwrap(), super::pen::Pen::Here);
    assert!(super::pen::think().is_some());

    // The third line comes late, the fourth not yet: whole, and she stays
    // here, read again after a restart as well.
    let frame = mac.rows_frame(PERSONAL, vec![lines[2].clone()]);
    told(db, &mut mac, frame, super::now()).await;
    received_at(db, &lines[2].id, given_up + 30_000_000).await;
    super::pen::reset_for_test();
    assert_eq!(
        at(given_up + 31_000_000).await.unwrap(),
        super::pen::Pen::Here
    );
    let rows = store::rows(db, OWNER, PERSONAL).await.unwrap();
    let late = rows
        .iter()
        .find(|row| row.id == lines[2].id)
        .expect("taken");
    assert!(!late.forgotten);
    assert_eq!(
        vector::holdings(&rows).unwrap().vector.get("dev_mac"),
        Some(&3)
    );
    super::pen::reset_for_test();
    schema.drop().await;
}

/// The Mac gives her back promising rows of two audiences and sends one of
/// them slowly, then nothing of the other: each line of the first keeps her
/// waiting, though that audience is no longer short, and the wait runs out
/// two minutes after the last of it.
#[tokio::test]
async fn a_catch_up_going_forward_in_one_audience_waits_for_the_other() {
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = schema("her_log_catch_up_two").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], base).await;
    let held = mac.epoch.expect("her mind is on the Mac");
    let lines: Vec<Row> = ["先睡了", "还没睡着"]
        .into_iter()
        .enumerate()
        .map(|(line, text)| {
            mac.write_body(
                PERSONAL,
                &format!("speech:m{line}"),
                "speech.said",
                Author::Her,
                Some(said(text, base / 1000)),
                base + line as i64,
            )
        })
        .collect();
    // Its own audience it promises one row of and never sends.
    let yielded = mac.frame(
        "lease.yield",
        Some("yield_two"),
        json!({ "epoch": held, "through": { PERSONAL: 2, OWN: 1 } }),
    );
    exchange(db, &mut mac, vec![yielded], base + 10).await;
    let granted = granted_at(db).await;
    let settings = on();
    let at = |micros: i64| super::pen::settle_for_at(db, &settings, Some(OWNER), micros);
    let waiting = |pen: &super::pen::Pen| matches!(pen, super::pen::Pen::CatchingUp { .. });
    for (line, landed) in [(0, 90_000_000), (1, 180_000_000)] {
        let frame = mac.rows_frame(PERSONAL, vec![lines[line].clone()]);
        told(db, &mut mac, frame, super::now()).await;
        received_at(db, &lines[line].id, granted + landed).await;
    }
    // Personal is whole; her own audience is still short.
    assert!(waiting(&at(granted + 200_000_000).await.unwrap()));
    let given_up = granted + 180_000_000 + super::pen::CATCH_UP_WAIT_MICROS;
    assert!(waiting(&at(given_up - 1).await.unwrap()));
    assert_eq!(at(given_up).await.unwrap(), super::pen::Pen::Here);
    super::pen::reset_for_test();
    schema.drop().await;
}

/// Her mind stays on the site: a computer asking for it, the owner being
/// there (`place`), talking there or saying 「让她来这里」(`force`), is
/// answered with nothing, and nothing here stops thinking for it.
#[tokio::test]
async fn a_device_asking_for_her_mind_is_not_handed_it() {
    let Some(schema) = schema("her_log_mind_stays").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    assert_eq!(settled(db).await, super::pen::Pen::Here);
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    let grants = count(db, "SELECT COUNT(*) FROM agent_lease_grants").await;
    for why in ["place", "talk", "force"] {
        let ask = mac.frame("lease.ask", None, json!({ "why": why, "epoch": 1 }));
        let outs = relay::take(
            db,
            &root(),
            &on(),
            mac.user,
            "dev_mac",
            Core::Pc,
            &mut mac.link,
            &ask,
            base,
        )
        .await
        .unwrap();
        assert!(outs.is_empty(), "{why}: {outs:?}");
        assert_eq!(super::pen::current(), super::pen::Pen::Here, "{why}");
        assert_eq!(super::pen::thinking(), 0, "{why}");
        assert!(
            super::pen::think().is_some(),
            "{why}: she still thinks here"
        );
    }
    assert_eq!(
        count(db, "SELECT COUNT(*) FROM agent_lease_grants").await,
        grants
    );
    assert!(
        lease::standing(db)
            .await
            .unwrap()
            .is_none_or(|grant| grant.held_by(NODE))
    );
    // Nor does anything else on the site that asks the rule to move her.
    let outcome = lease::request(
        db,
        &on(),
        myriad_persona_log::Request::Force {
            to: "dev_mac".into(),
        },
        base,
    )
    .await
    .unwrap();
    assert!(matches!(outcome, lease::Outcome::NotAHost), "{outcome:?}");
    super::pen::reset_for_test();
    schema.drop().await;
}

/// A device that held her mind from before it stayed on the site is made
/// to give it back by the next check (`lease::watch`), the way syncing off
/// takes it back: she thinks on the site again.
#[tokio::test]
async fn a_device_holding_her_mind_from_before_gives_it_back() {
    let Some(schema) = schema("her_log_mind_comes_home").await else {
        return;
    };
    let db = &schema.db;
    super::pen::reset_for_test();
    settled(db).await;
    let base = super::now();
    let mut mac = Side::new("dev_mac");
    mac.now = base;
    // Before: the owner at the Mac, her mind handed there.
    let old_way = lease::minds_go_to_devices_in_test(true);
    let ask = mac.frame("lease.ask", None, json!({ "why": "talk" }));
    exchange(db, &mut mac, vec![ask], base).await;
    let held = mac.epoch.expect("her mind is on the Mac");
    assert!(
        lease::standing(db)
            .await
            .unwrap()
            .unwrap()
            .held_by("dev_mac")
    );
    // Now: it stays on the site.
    drop(old_way);
    let grant = lease::watch(db, &on(), base + 1)
        .await
        .unwrap()
        .expect("brought back");
    assert!(grant.held_by(NODE) && grant.epoch > held, "{grant:?}");
    assert_eq!(grant.how, myriad_persona_log::How::Force);
    assert_eq!(settled(db).await, super::pen::Pen::Here);
    // Nothing more to do on the next check.
    assert!(lease::watch(db, &on(), base + 2).await.unwrap().is_none());
    super::pen::reset_for_test();
    schema.drop().await;
}
