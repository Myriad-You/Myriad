//! The recorded script (`settle_golden_tests`) with what they asked not to
//! keep gone over the core's way too (`asked::stepped`), each pass
//! (`settle_raw::stepped`), and what each kept put on her nodes
//! (`memory_nodes::stepped`).

use super::super::stepped as passes;
use super::the_old_way_of_going_over_a_private_talk_as_recorded;
use crate::services::agent::merope::asked::stepped::{Seen, Way, seen};
use crate::services::agent::merope::keeping::{self, Lane, Part, Told};
use crate::services::agent::merope::memory_nodes::stepped as nodes;
use myriad_memory::keep::pass::nodes::Came;

/// The same script to the same manifest, the way it was said to go; whether
/// there was anything to play it on. Whoever writes the manifest writes it
/// the old way.
fn plays(way: Way) -> bool {
    let writes = std::env::var("MYRIAD_SETTLE_GOLDEN_WRITE").as_deref() == Ok("1");
    if writes || crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"]).is_none() {
        eprintln!("settle golden: {way:?} not played");
        return false;
    }
    the_old_way_of_going_over_a_private_talk_as_recorded();
    true
}

/// It with what they asked not to keep gone over `way` (`asked::stepped`);
/// what the core's steps were held to.
fn played(way: Way) -> Option<Seen> {
    let _on = way.on();
    plays(way).then(seen)
}

/// It with each pass gone over `way` (`settle_raw::stepped`).
fn passes_played(way: Way) -> Option<passes::Seen> {
    let _on = passes::on(way);
    plays(way).then(passes::seen)
}

/// The old way on a tape, and the core's steps held to it: they ask for the
/// same things in the same order and words, and come to the same end.
#[test]
fn the_cores_steps_go_as_the_old_way_on_a_tape() {
    let Some(seen) = played(Way::Taped) else {
        return;
    };
    eprintln!(
        "settle golden: held to a tape {} times, the same by lane {:?}",
        seen.times, seen.same
    );
    assert!(seen.differs.is_empty() && seen.ends == 0, "{seen:?}");
    // In going over a stretch, and in a job of its own.
    let on: Vec<Option<Lane>> = (seen.same.iter())
        .filter(|(_, same)| **same > 0)
        .map(|(lane, _)| *lane)
        .collect();
    assert_eq!(on, [None, Some(Lane::Pass)]);
}

/// By the core's steps instead: the same manifest.
#[test]
fn the_same_script_by_the_cores_steps() {
    if let Some(seen) = played(Way::Stepped) {
        assert_eq!(seen.times, 0, "gone over the old way");
        assert!(seen.stepped > 0, "never gone over by them");
    }
}

/// Each pass the old way on a tape, and the core's steps held to it: what
/// they read, ask, and see of the time, on each lane in the same order and
/// words, whichever of two lanes came first; and the same end.
#[test]
fn the_cores_passes_go_as_the_old_way_on_a_tape() {
    let Some(seen) = passes_played(Way::Taped) else {
        return;
    };
    eprintln!(
        "settle golden: {} passes held to a tape, {} with two lanes at once, the same by lane {:?}",
        seen.times, seen.beside, seen.same
    );
    assert!(seen.differs.is_empty() && seen.ends == 0, "{seen:?}");
    assert_eq!(seen.stepped, 0);
    let on: Vec<Option<Lane>> = (seen.same.iter())
        .filter(|(_, same)| **same > 0)
        .map(|(lane, _)| *lane)
        .collect();
    assert_eq!(on, [Lane::Pass, Lane::Doubts, Lane::Again].map(Some));
    assert!(seen.beside > 0, "never two lanes at once");
    assert!(seen.told.iter().any(|told| told.asked_again > 0));
}

/// Each pass by the core's steps instead: the same manifest.
#[test]
fn the_same_script_with_passes_by_the_cores_steps() {
    if let Some(seen) = passes_played(Way::Stepped) {
        assert_eq!(seen.times, 0, "gone over the old way");
        assert!(seen.stepped > 0, "never gone over by them");
    }
}

/// It with what each stretch kept put on her nodes, and how their life
/// stands, gone over `way` (`memory_nodes::stepped`).
fn nodes_played(way: Way) -> Option<nodes::Seen> {
    let _on = nodes::on(way);
    plays(way).then(nodes::seen)
}

/// What is written of how their life stands, and what is asked again; and
/// what is on her nodes already gone over too: the script has lines never
/// read kept for good one by one (day 5, segment 4).
fn all_that_comes_of_it(seen: &nodes::Seen) {
    let came: Vec<&Came> = seen
        .came
        .iter()
        .filter_map(|came| came.as_ref().ok())
        .collect();
    assert!(came.iter().any(|came| came.placed > 0), "none put on them");
    let written = |came: &&Came| came.written.as_ref().is_ok_and(|rows| *rows > 0);
    assert!(came.iter().any(written), "nothing written of their life");
    let again = |told: &Told| matches!(told, Told::AskedAgain { .. });
    assert!(seen.told.iter().any(again), "never asked again");
    assert!(seen.put > 0, "none on them already");
}

/// What a stretch kept the old way on a tape, and the core's steps held to
/// it: what they read, ask, write and tell, in the same order and words.
#[test]
fn the_core_puts_them_on_her_nodes_as_the_old_way_on_a_tape() {
    let Some(seen) = nodes_played(Way::Taped) else {
        return;
    };
    eprintln!(
        "settle golden: her nodes held to a tape {} times, {} of them of what is there already, \
         {} things the same",
        seen.times, seen.put, seen.same
    );
    assert!(seen.differs.is_empty() && seen.ends == 0, "{seen:?}");
    assert_eq!(seen.stepped, 0);
    assert!(seen.times > 0 && seen.same > seen.times);
    all_that_comes_of_it(&seen);
}

/// By the core's steps instead: the same manifest.
#[test]
fn the_same_script_with_her_nodes_by_the_cores_steps() {
    if let Some(seen) = nodes_played(Way::Stepped) {
        assert_eq!(seen.times, 0, "gone over the old way");
        assert!(seen.stepped > 0, "never gone over by them");
        all_that_comes_of_it(&seen);
    }
}

/// As the site plays it with its settings so: all of it one way, from its
/// jobs being taken up to what follows their commit; what was counted of it
/// as held to, and what went by the core's steps, and whether astray.
fn as_the_site(way: Way) -> Option<(impl Fn(&str) -> u64, Vec<(Part, bool)>)> {
    let _alone = keeping::COUNTED.blocking_lock();
    let _on = keeping::as_though_set(way);
    let count = || serde_json::to_value(keeping::beside_counts()).unwrap();
    let before = count();
    keeping::gone_by_core();
    if !plays(way) {
        return None;
    }
    let after = count();
    eprintln!("settle golden, as the site: {way:?} {after}");
    let more = move |name: &str| {
        let of = |counts: &serde_json::Value| counts.pointer(name).and_then(|one| one.as_u64());
        of(&after).unwrap_or(0) - of(&before).unwrap_or(0)
    };
    Some((more, keeping::gone_by_core()))
}

/// Beside it: the same manifest, and each job held to once it is over.
#[test]
fn the_same_script_with_the_cores_steps_beside_it() {
    let Some((more, by_core)) = as_the_site(Way::Taped) else {
        return;
    };
    for held in ["/jobs", "/held/pass", "/held/nodes", "/held/notToKeep"] {
        assert!(more(held) > 0, "{held}");
    }
    for none in [
        "/differs",
        "/broke",
        "/otherLimits",
        "/tooMuch",
        "/notTaped",
        "/notHeld",
    ] {
        assert_eq!(more(none), 0, "{none}");
    }
    assert!(by_core.is_empty(), "{by_core:?}");
}

/// By them: the same manifest, and nothing held to anything.
#[test]
fn the_same_script_all_by_the_cores_steps() {
    let Some((more, by_core)) = as_the_site(Way::Stepped) else {
        return;
    };
    for part in [Part::NotToKeep, Part::Pass, Part::Nodes] {
        assert!(by_core.contains(&(part, false)), "{part:?}: {by_core:?}");
    }
    assert!(by_core.iter().all(|(_, astray)| !astray), "{by_core:?}");
    assert_eq!(more("/jobs"), 0);
}
