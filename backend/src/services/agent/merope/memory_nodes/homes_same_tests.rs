//! Where every row goes, as this site had it before the rules moved into
//! the core (`myriad_nodes::hang`): every source, venue, account, evidence
//! and earlier row put together, digested by source. The digests were
//! recorded from the site's own rules as they were then; a deliberate
//! change of the rules records them again (what the test prints).
//!
//! What each answer looks like, one by one, is in the core's shared cases
//! (`crates/conformance/v2/nodes/hang.json` and beside it) and in
//! [`super::homes`]'s own tests; this only says that none of the rest moved.

use chrono::NaiveDate;
use myriad_nodes::hang::{day_bounds, row_intent};
use myriad_persona_sync::canonical::sha256_hex;
use serde_json::{Value, json};

use super::{
    hanging,
    homes::{self, Before, Hang, Home, Named},
};
use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::OWN_VENUE;
use crate::services::agent::merope::clock::Zone;

const SOURCES: [&str; 13] = [
    "about_me",
    "us",
    "lands",
    "sore",
    "bit",
    "group_day",
    "jargon",
    "narrative",
    "chat",
    "thread",
    "want",
    "day_with",
    "",
];

/// Every row of `source`, with every earlier row and site owner.
fn each(source: &str, mut on: impl FnMut(&agent_memories::Model, Option<&Before>, Option<i32>)) {
    let evidence = [
        None,
        Some("「小笼包来了」"),
        Some("\"handle\""),
        Some(r#"{"handle": " 包\u0007子 "}"#),
        Some(r#"{"handle": "小笼包", "day": "2026-11-03"}"#),
        Some(r#"{"handle": "  ", "told": null}"#),
        Some(r#"{"handle": 7, "told": "A", "day": "昨天"}"#),
        Some(r#"{"day": 5}"#),
    ];
    let contents = [" 叫他小笼包 ", " \n\t", "\u{7}我们\u{0}俩\t一起\n看过海"];
    let befores = [
        None,
        Some(("sore", Some("superseded"))),
        Some(("sore", Some("forgiven"))),
        Some(("sore", None)),
        Some(("chat", Some("forgiven"))),
    ]
    .map(|before| {
        before.map(|(source, reason)| Before {
            id: "mem_0".into(),
            source: source.into(),
            reason: reason.map(str::to_string),
        })
    });
    let at = crate::clock::now().fixed_offset();
    let mut row = agent_memories::Model {
        id: String::new(),
        user_id: None,
        kind: "fact".into(),
        content: String::new(),
        evidence: None,
        speaker: String::new(),
        source: source.into(),
        venue: String::new(),
        audience: json!([]),
        concepts: json!([]),
        importance: 0.5,
        access_count: 0,
        last_accessed_at: None,
        valid_from: at,
        invalid_at: None,
        invalid_reason: None,
        created_at: at,
        updated_at: at,
        superseded_by: None,
        origin: "site".into(),
        happened: None,
        refs: None,
        written_by: None,
        words_at: None,
    };
    for id in ["mem_1", "day_2026-11-04"] {
        row.id = id.into();
        // The last is no venue the site writes: a row of an account in none
        // of the others is read as of its private talk.
        for venue in ["private", "group:qq:5", "group:", OWN_VENUE, "elsewhere"] {
            row.venue = venue.into();
            for user_id in [None, Some(7), Some(1), Some(-1)] {
                row.user_id = user_id;
                for speaker in ["agent", "user"] {
                    row.speaker = speaker.into();
                    for content in contents {
                        row.content = content.into();
                        for evidence in evidence {
                            row.evidence = evidence.map(str::to_string);
                            for before in &befores {
                                for owner in [None, Some(1)] {
                                    on(&row, before.as_ref(), owner);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// `home` as it is written: a view its row does not count for (`counts`)
/// is an entry.
fn said(home: Option<Home>, counts: bool) -> String {
    let Some(home) = home else {
        return "-\n".into();
    };
    let named = match home.named {
        Named::Person(user_id) => format!("person {user_id}"),
        Named::Group(group) => format!("group {group}"),
        Named::Her => "her".into(),
    };
    let hang = match home.hang {
        Hang::Entry { said_by } => format!("entry {said_by:?}"),
        Hang::Span { said_by, day } => format!("span {said_by:?} {day:?}"),
        Hang::View { view, instead } if counts => format!("view {view} not {instead:?}"),
        Hang::View { instead, .. } => format!("entry {instead:?}"),
        Hang::Open { follows, closed } => format!("open {follows:?} {closed}"),
    };
    format!(
        "{} {} {} | {named} | {hang} | {}\n",
        home.user_id, home.audience, home.key, home.text
    )
}

#[test]
fn every_row_still_goes_where_it_went() {
    let mut got = Vec::new();
    for source in SOURCES {
        let (mut all, mut homed) = (String::new(), 0);
        each(source, |row, before, owner| {
            let home = homes::home(row, before, owner);
            let counts = home
                .as_ref()
                .is_some_and(|home| homes::counts(row, &home.audience));
            let line = said(home, counts);
            homed += usize::from(line != "-\n");
            all.push_str(&line);
        });
        got.push(format!(
            "{source}: {homed} {}",
            &sha256_hex(all.as_bytes())[..16]
        ));
    }
    assert_eq!(
        got,
        [
            "about_me: 3840 482cf6eb086725fa",
            "us: 2560 a593a2f5afa297cc",
            "lands: 3840 e5c3688ca4bd902e",
            "sore: 3200 59c298c382146db2",
            "bit: 4320 4d7142fc2e7ebaa1",
            "group_day: 1280 2e872c96075bb5f5",
            "jargon: 1280 b7bb776ce88e26d3",
            "narrative: 1280 8101a33104d12464",
            "chat: 640 f6919ac3877240b2",
            "thread: 0 353c1926133c3dc1",
            "want: 0 353c1926133c3dc1",
            "day_with: 0 353c1926133c3dc1",
            ": 0 353c1926133c3dc1",
        ]
    );
}

/// Nodes with sore spots on them in every way they come to be, and what
/// each row follows.
fn each_item(mut on: impl FnMut(Option<&Value>, Option<&str>, &str)) {
    let version = |because: &[&str]| json!({"value": {"because": because}});
    let item = |because: &[&str], history: Value, rivals: Value| {
        let mut item = version(because);
        item["history"] = history;
        item["rivals"] = rivals;
        item
    };
    let zero = &["memory:mem_0"][..];
    let talked = &["span:talked"][..];
    let heads = [
        None,
        Some(json!({})),
        Some(json!({"open": {}})),
        Some(json!({"open": {"sore-mem_0": version(zero)}})),
        Some(json!({"open": {"o-talk": version(zero), "sore-x": version(&["memory:mem_01"])}})),
        Some(json!({"open": {
            "o-talk": version(zero),
            "sore-x": item(talked, json!([version(talked), version(zero)]), json!([])),
        }})),
        Some(json!({"open": {
            "sore-y": item(talked, Value::Null, json!([version(zero)])),
            "sore-b": version(zero),
        }})),
        Some(json!({"open": {"sore-z": {"value": {}}, "sore-a": {"history": [{}]}}})),
    ];
    let long = "m".repeat(80);
    for head in &heads {
        for follows in [
            None,
            Some("mem_0"),
            Some("own:心结.x-y_1"),
            Some(long.as_str()),
        ] {
            for memory in ["mem_1", "own:心结.x-y_1", long.as_str()] {
                on(head.as_ref(), follows, memory);
            }
        }
    }
}

#[test]
fn a_sore_spot_is_still_kept_on_the_same_item() {
    let mut all = String::new();
    each_item(|head, follows, memory| {
        all.push_str(&hanging::item_of(head, follows, memory));
        all.push('\n');
    });
    assert_eq!(&sha256_hex(all.as_bytes())[..16], "0615a841e0ebfb16");
}

/// Three years of days in zones that turn at, before and after midnight.
fn each_day(mut on: impl FnMut(Zone, NaiveDate)) {
    for zone in [
        Zone::Named(chrono_tz::Asia::Shanghai),
        Zone::Named(chrono_tz::America::New_York),
        Zone::Named(chrono_tz::America::Sao_Paulo),
        Zone::Named(chrono_tz::America::Havana),
        Zone::Named(chrono_tz::Pacific::Apia),
    ] {
        for (year, days) in [(2011, 365), (2018, 365), (2025, 365)] {
            let first = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
            for day in first.iter_days().take(days) {
                on(zone, day);
            }
        }
    }
}

#[test]
fn a_day_still_runs_from_its_midnight_to_the_next() {
    let mut all = String::new();
    each_day(|zone, day| all.push_str(&format!("{day} {:?}\n", day_bounds(day, &zone))));
    assert_eq!(&sha256_hex(all.as_bytes())[..16], "2b855d912c2d8b83");
}

fn each_intent(mut on: impl FnMut(&str, &str, Option<&str>)) {
    let long = "问".repeat(1200);
    let spaced = format!("{}\u{7} {}", "问".repeat(999), "问");
    let about_long =
        json!({"about": "很长".repeat(600), "due": "2026-10-30T08:00:00+08:00"}).to_string();
    for source in ["thread", "want"] {
        for content in [
            "",
            " \n\u{0}",
            " 问他\u{7}考得怎么样 ",
            long.as_str(),
            spaced.as_str(),
        ] {
            for evidence in [
                None,
                Some("「明天考试」"),
                Some("[]"),
                Some(r#"{"about": "考试", "due": "2026-10-30T00:00:00+00:00"}"#),
                Some(r#"{"about": " \t", "due": "2026-10-30T00:00:00.123456789Z"}"#),
                Some(r#"{"about": 5, "due": "明天"}"#),
                Some(r#"{"about": "考\u0007试\n一", "due": null}"#),
                Some(about_long.as_str()),
            ] {
                on(source, content, evidence);
            }
        }
    }
}

#[test]
fn a_row_still_says_the_same_as_her_intent() {
    let mut all = String::new();
    each_intent(|source, content, evidence| {
        let said = row_intent(source, content, evidence).map(|said| (said.text, said.due));
        all.push_str(&format!("{said:?}\n"));
    });
    assert_eq!(&sha256_hex(all.as_bytes())[..16], "c6b9199eb5012fb6");
}
