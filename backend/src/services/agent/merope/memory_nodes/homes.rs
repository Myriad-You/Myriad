//! Where each of her other memory sources goes on her nodes (decisions D1,
//! N4, N5, N6): one memory row, as it is written today, and what it is on a
//! node. The rules are the shared core's ([`myriad_nodes::hang`], with the
//! table of sources), the same on every host; here is only what the site
//! adds to them: which audience a row's `venue` is, whose copy of her that
//! audience is kept in, and which account a person or a group is.
//!
//! Groups and her own are kept with the site owner, so none of them go
//! anywhere without one. The one exception to nothing being put in another
//! audience than its own, a person's own words about themselves in a group,
//! is [`super::group_facts`].

use myriad_nodes::hang::{self, Row};
pub(crate) use myriad_nodes::hang::{HER_NAME, Hang, clean};

#[cfg(test)]
use chrono::NaiveDate;
#[cfg(test)]
use myriad_nodes::SaidBy;
#[cfg(test)]
use serde_json::Value;

use super::audience;
use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::OWN_VENUE;

/// Whom a node is, for its name when it is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Named {
    Person(i32),
    Group(String),
    Her,
}

/// Where one row goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Home {
    /// Whose copy of her, and which audience.
    pub user_id: i32,
    pub audience: String,
    pub key: String,
    pub named: Named,
    pub hang: Hang,
    pub text: String,
}

/// The row a new one took the place of: its id, source and why it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Before {
    pub id: String,
    pub source: String,
    pub reason: Option<String>,
}

/// Whose copy of her `row` is in, and which audience: a group's, her own,
/// or, for any other venue, the private talk of the account it is of.
fn kept_in(row: &agent_memories::Model, site_owner: Option<i32>) -> Option<(i32, String)> {
    if row.venue == OWN_VENUE {
        return Some((site_owner?, audience::OWN.to_string()));
    }
    if let Some(group) = row.venue.strip_prefix("group:") {
        return (!group.is_empty()).then_some((site_owner?, audience::group(group)));
    }
    let user_id = them(row)?;
    Some((user_id, audience::private_talk(user_id, site_owner)))
}

/// The account a row is of, if any.
fn them(row: &agent_memories::Model) -> Option<i32> {
    row.user_id.filter(|user_id| *user_id > 0)
}

fn as_row(row: &agent_memories::Model) -> Row<'_> {
    Row {
        id: &row.id,
        source: &row.source,
        speaker: &row.speaker,
        content: &row.content,
        evidence: row.evidence.as_deref(),
    }
}

/// Where `row` goes on her nodes, if anywhere; `before` is the row it took
/// the place of, if any. A view is not yet asked whether its row counts for
/// one ([`counts`], [`Hang::settled`]).
pub(crate) fn home(
    row: &agent_memories::Model,
    before: Option<&Before>,
    site_owner: Option<i32>,
) -> Option<Home> {
    let (user_id, audience) = kept_in(row, site_owner)?;
    let person = them(row).map(|user_id| audience::person_key(&audience, user_id));
    let before = before.map(|before| hang::Before {
        id: &before.id,
        source: &before.source,
        reason: before.reason.as_deref(),
    });
    let home = hang::home(
        &as_row(row),
        &audience,
        person
            .as_deref()
            .and_then(|key| key.strip_prefix("person:")),
        before.as_ref(),
    )?;
    Some(Home {
        user_id,
        key: home.key,
        named: match home.named {
            hang::Named::Person => Named::Person(them(row)?),
            hang::Named::Group => Named::Group(audience.strip_prefix("group:")?.to_string()),
            hang::Named::Her => Named::Her,
        },
        hang: home.hang,
        text: home.text,
        audience,
    })
}

/// Whether `row`, kept in `audience`, is evidence that counts for a view,
/// as the core says. A venue the site knows no audience by is no one's
/// private talk to it, though the row is kept with that account's.
pub(crate) fn counts(row: &agent_memories::Model, audience: &str) -> bool {
    (row.venue == "private" || row.venue == OWN_VENUE) && hang::counts(&as_row(row), audience)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn row(
        source: &str,
        venue: &str,
        user_id: Option<i32>,
        evidence: Value,
    ) -> agent_memories::Model {
        let at = crate::clock::now().fixed_offset();
        agent_memories::Model {
            id: "mem_1".into(),
            user_id,
            kind: "fact".into(),
            content: " 叫他小笼包 ".into(),
            evidence: (!evidence.is_null()).then(|| evidence.to_string()),
            speaker: "agent".into(),
            source: source.into(),
            venue: venue.into(),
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
        }
    }

    #[test]
    fn each_source_goes_to_its_node_in_the_audience_it_was_said_in() {
        let owner = Some(1);
        let us = home(&row("us", "private", Some(7), Value::Null), None, owner).unwrap();
        assert_eq!(
            (us.user_id, us.audience.as_str(), us.key.as_str()),
            (7, "personal:7", "person:7")
        );
        assert!(matches!(us.hang, Hang::View { view: "us", .. }));
        assert_eq!(us.text, "叫他小笼包");
        // The site owner's own talk is under the core's one name.
        let mine = home(&row("us", "private", Some(1), Value::Null), None, owner).unwrap();
        assert_eq!(mine.audience, "personal:local-owner");

        let lands = home(
            &row("lands", "group:qq:5", Some(7), Value::Null),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            (lands.user_id, lands.audience.as_str(), lands.key.as_str()),
            (1, "group:qq:5", "group:qq:5")
        );
        assert_eq!(
            lands.hang,
            Hang::View {
                view: "lands",
                instead: vec![SaidBy::OtherPerson]
            }
        );
        // No site owner, no group.
        assert!(
            home(
                &row("lands", "group:qq:5", Some(7), Value::Null),
                None,
                None
            )
            .is_none()
        );

        let told = home(
            &row("about_me", "group:qq:5", None, Value::Null),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            (told.key.as_str(), told.audience.as_str()),
            ("her", "group:qq:5")
        );
        assert_eq!(
            told.hang,
            Hang::Entry {
                said_by: vec![SaidBy::OtherPerson]
            }
        );
        let told = home(
            &row("about_me", "private", Some(7), Value::Null),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            (told.key.as_str(), told.audience.as_str()),
            ("her", "personal:7")
        );

        let bit = home(
            &row("bit", "private", Some(7), json!({"handle": "包子"})),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(bit.text, "包子：叫他小笼包");
        assert_eq!(
            bit.hang,
            Hang::Entry {
                said_by: vec![SaidBy::Her, SaidBy::Partner]
            }
        );
        let bit = home(
            &row("bit", "group:qq:5", Some(1), json!({"handle": "小笼包"})),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            (bit.key.as_str(), bit.text.as_str()),
            ("group:qq:5", "叫他小笼包")
        );

        let day = home(
            &row(
                "group_day",
                "group:qq:5",
                Some(1),
                json!({"day": "2026-11-05"}),
            ),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            day.hang,
            Hang::Span {
                said_by: vec![SaidBy::Her, SaidBy::OtherPerson],
                day: NaiveDate::from_ymd_opt(2026, 11, 5)
            }
        );
        let mut narrative = row("narrative", OWN_VENUE, None, Value::Null);
        narrative.id = "day_2026-11-04".into();
        let narrative = home(&narrative, None, owner).unwrap();
        assert_eq!(
            (narrative.audience.as_str(), narrative.key.as_str()),
            ("own:", "her")
        );
        assert!(matches!(narrative.hang, Hang::Span { day: Some(_), .. }));

        let jargon = home(
            &row(
                "jargon",
                "group:qq:5",
                None,
                json!({"term": "x", "told": "A"}),
            ),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            jargon.hang,
            Hang::Entry {
                said_by: vec![SaidBy::OtherPerson]
            }
        );

        // Sources that stay rows.
        for source in [
            "day_with",
            "stranger",
            "maybe_is",
            "spoke_up",
            "lesson",
            "chat_note",
            "game",
            "thread",
        ] {
            assert!(
                home(&row(source, "private", Some(7), Value::Null), None, owner).is_none(),
                "{source}"
            );
        }
    }

    #[test]
    fn a_sore_spot_follows_the_one_it_took_the_place_of() {
        let owner = Some(1);
        let sore = home(
            &row("sore", "group:qq:5", Some(7), Value::Null),
            None,
            owner,
        )
        .unwrap();
        assert_eq!(
            (sore.user_id, sore.audience.as_str(), sore.key.as_str()),
            (1, "group:qq:5", "person:7")
        );
        assert_eq!(
            sore.hang,
            Hang::Open {
                follows: None,
                closed: false
            }
        );
        let was = Before {
            id: "mem_0".into(),
            source: "sore".into(),
            reason: Some("superseded".into()),
        };
        let mended = home(
            &row("sore", "private", Some(7), Value::Null),
            Some(&was),
            owner,
        )
        .unwrap();
        assert_eq!(
            mended.hang,
            Hang::Open {
                follows: Some("mem_0".into()),
                closed: false
            }
        );
        // An ordinary fact is nothing here; one that let a sore go closes it.
        assert!(
            home(
                &row("chat", "private", Some(7), Value::Null),
                Some(&was),
                owner
            )
            .is_none()
        );
        let forgiven = Before {
            reason: Some("forgiven".into()),
            ..was
        };
        let let_go = home(
            &row("chat", "private", Some(7), Value::Null),
            Some(&forgiven),
            owner,
        )
        .unwrap();
        assert_eq!(
            let_go.hang,
            Hang::Open {
                follows: Some("mem_0".into()),
                closed: true
            }
        );
    }
}
