//! What a g0 world pins when two runs of it, each on a database of its own,
//! are to leave the same bytes behind: the times and ids that reach what the
//! model is shown, which are otherwise the site's own clock and random. Off
//! unless a world sets [`World::pins`](super::g0::World::pins) before it is
//! entered, and off, every value here is the one it was given.
//!
//! A world with pins has a new database to itself and enters it once. Her
//! log's clock never goes back, so one row stamped by the site's own clock
//! first would hold it past the script for good; and the counts start at one,
//! so a second world on the same database would give ids again.
//!
//! What is due, claims, and when a job runs out stay on the site's clock: the
//! database compares those with its own `NOW()`.

use chrono::{DateTime, FixedOffset};

use super::g0;

/// How many of each were given so far.
#[derive(Debug, Default)]
pub(crate) struct Pins {
    memories: u64,
    topics: u64,
    stamps: u64,
}

/// One more of what `of` counts; none when nothing is pinned.
fn counted(of: impl FnOnce(&mut Pins) -> &mut u64) -> Option<u64> {
    g0::with(|world| {
        world.pins.as_mut().map(|pins| {
            let count = of(pins);
            *count += 1;
            *count
        })
    })
    .flatten()
}

/// When a memory is written, and its id (`<prefix>_` and 32 digits, as the
/// site's own has): each memory a microsecond after the one before it, since
/// a paused clock stands still over a whole job and the site's never does.
pub(crate) fn memory(
    prefix: &str,
    now: DateTime<FixedOffset>,
    id: String,
) -> (DateTime<FixedOffset>, String) {
    let Some(n) = counted(|pins| &mut pins.memories) else {
        return (now, id);
    };
    let world = g0::now().expect("pins are a world's");
    let at = world + chrono::Duration::microseconds(n as i64);
    (at.fixed_offset(), format!("{prefix}_{n:032}"))
}

/// The key of a topic begun again under a forgotten one's name, of as many
/// digits as the site's own; none when nothing is pinned.
pub(crate) fn topic_key() -> Option<String> {
    counted(|pins| &mut pins.topics).map(|n| format!("minted:t{n:024}"))
}

/// The time her log's clock is moved on by, in microseconds: each time a
/// millisecond after the one before it, as the rows one job writes mostly
/// land on the site, where the later of them is shown first. Two in the same
/// millisecond are shown the other way about, and that is not gone over here.
pub(crate) fn log_now(now: i64) -> i64 {
    let Some(n) = counted(|pins| &mut pins.stamps) else {
        return now;
    };
    let world = g0::now().expect("pins are a world's");
    (world + chrono::Duration::milliseconds(n as i64)).timestamp_micros()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given() -> (DateTime<FixedOffset>, String) {
        let at = DateTime::parse_from_rfc3339("2026-12-01T00:00:00.123456+00:00").unwrap();
        (at, "mem_given".to_string())
    }

    #[tokio::test(start_paused = true)]
    async fn unpinned_every_value_is_the_one_given() {
        let (at, id) = given();
        for entered in [false, true] {
            if entered {
                g0::enter(g0::World::new(0.5));
            }
            assert_eq!(memory("mem", at, id.clone()), given());
            assert_eq!(topic_key(), None);
            assert_eq!(log_now(7), 7);
        }
        g0::leave();
    }

    #[tokio::test(start_paused = true)]
    async fn pinned_they_come_from_the_world_one_after_another() {
        let mut world = g0::World::new(0.5);
        let base = world.base.fixed_offset();
        world.pins = Some(Pins::default());
        g0::enter(world);
        let (at, id) = given();
        let first = memory("mem", at, id.clone());
        let second = memory("own", at, id);
        assert_eq!(first.0, base + chrono::Duration::microseconds(1));
        assert_eq!(first.1, "mem_00000000000000000000000000000001");
        assert_eq!(second.0, base + chrono::Duration::microseconds(2));
        assert_eq!(second.1, "own_00000000000000000000000000000002");
        assert_eq!(
            topic_key().as_deref(),
            Some("minted:t000000000000000000000001")
        );
        assert_eq!(log_now(7), base.timestamp_micros() + 1_000);
        assert_eq!(log_now(7), base.timestamp_micros() + 2_000);
        g0::leave();
    }
}
