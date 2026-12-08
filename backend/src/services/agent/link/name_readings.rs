//! How names are read aloud (`names.readings`, a `stream.state` her host
//! sends): the site's whole list, after welcome and whenever it changes, on
//! a link where both listed `streams`. Only the newest counts, so a list
//! that would not fit in a frame is not sent at all (the child would take
//! what was left out as forgotten): the last one sent stands. Never who told
//! her or where.

use sea_orm::DatabaseConnection;
use serde_json::json;

use crate::services::agent::merope::readings::{self, Reading};

use super::connection::Outgoing;

pub(super) const NAME: &str = "names.readings";
const VERSION: u64 = 1;
/// Room left in a frame (the contract's `limits.maxFrameBytes`) for what is
/// around the list.
const AROUND: usize = 1_024;

/// The list as it is now; `None` when it cannot be read.
pub(super) async fn current(db: &DatabaseConnection) -> Option<Vec<Reading>> {
    match readings::all(db).await {
        Ok(list) => Some(list),
        Err(error) => {
            tracing::warn!(%error, "[link] how names are read could not be read");
            None
        }
    }
}

/// The `stream.state` telling `list`; `None` when it would not fit.
pub(super) fn frame(list: &[Reading]) -> Option<Outgoing> {
    let value = json!({ "readings": list });
    let size = value.to_string().len();
    if size > super::max_frame_bytes().saturating_sub(AROUND) {
        tracing::warn!(
            readings = list.len(),
            size,
            "[link] how names are read is too long for a frame: not sent"
        );
        return None;
    }
    Some(Outgoing::latest(
        "stream.state",
        json!({
            "name": NAME,
            "version": VERSION,
            "at": crate::clock::now().timestamp_millis(),
            "value": value,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_goes_whole_or_not_at_all() {
        let one = Reading {
            written: "葵".into(),
            lang: "zh".into(),
            reading: "阿欧伊".into(),
        };
        let sent = frame(std::slice::from_ref(&one)).unwrap();
        assert_eq!(sent.t, "stream.state");
        assert_eq!(sent.body["name"], NAME);
        assert_eq!(sent.body["version"], 1);
        assert_eq!(
            sent.body["value"],
            json!({"readings": [{"written": "葵", "lang": "zh", "reading": "阿欧伊"}]})
        );
        // Checked as the core checks a host's frame.
        let checked = myriad_her_link::check(
            &json!({"v": 1, "t": sent.t, "seq": 1, "ack": 0, "at": 1, "body": sent.body}),
            &["host".to_string()],
        );
        assert!(checked.is_ok(), "{checked:?}");
        let many = vec![
            Reading {
                written: "w".repeat(24),
                lang: "en".into(),
                reading: "r".repeat(48),
            };
            4_000
        ];
        assert!(frame(&many).is_none());
    }
}
