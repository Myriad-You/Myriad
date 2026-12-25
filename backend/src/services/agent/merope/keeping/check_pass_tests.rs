//! What a pass held to a tape is red for. The tape is made here from what
//! the core itself wants, put on it as the way here would, and then spoiled.
//! No database, and no model.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use myriad_memory::keep::pass::{Kind, Line, Moment, Node, Outcome, Pass, Placing, Read, What};
use myriad_memory::keep::step::{self, Deadline, Done, Got, Note, Want};
use serde_json::{Value, json};

use super::check::lane_of;
use super::tape::{Kept, Tape, Wanted};
use super::{Differs, How, Lane, Replayed, host, reads, replay_pass};
use crate::services::agent::merope::clock::Zone;
use crate::services::agent::merope::memory_nodes::audience;

pub(super) const OWNER: i32 = 7;

pub(super) fn minute(nth: i64) -> Moment {
    let at = chrono::DateTime::from_timestamp(1_790_000_000 + nth * 60, 0);
    Moment(at.unwrap().fixed_offset())
}

fn lines() -> Vec<Line> {
    let texts = [
        "我下个月要去东京出差一周",
        "我周末还要去学做陶艺课",
        "前面那两句当我没说",
        "我家的猫今天满三岁了",
    ];
    (texts.iter().zip(0..))
        .map(|(text, nth)| Line {
            message: nth.to_string(),
            theirs: true,
            text: text.to_string(),
            at: minute(nth),
            gone: false,
            in_game: false,
            passed: Vec::new(),
        })
        .collect()
}

pub(super) fn begun() -> Pass {
    Pass {
        owner: OWNER,
        from: minute(0),
        last: minute(3),
        read: Vec::new(),
        partway: None,
        placing: Placing {
            system: "Where each goes.".into(),
            schema: json!({ "type": "object" }),
        },
    }
}

/// Two of the first answer's facts doubted, and a line it left asked about
/// again.
fn answers() -> BTreeMap<&'static str, VecDeque<String>> {
    let fact = |text: &str, evidence: &str, from: usize| {
        json!({
            "fact": text, "evidence": evidence, "from": [from], "concepts": [], "whenFor": [],
            "topic": { "on": "", "name": "" },
            "happened": { "from": "", "to": "", "about": false },
            "state": "", "open": null, "replaces": [],
        })
    };
    let answer = |lasting: &[Value], let_go: &[usize]| {
        json!({
            "lasting": lasting, "tookBack": [], "moment": [], "known": [], "letGo": let_go,
            "said": [], "own": [], "putOnto": [], "notToKeep": [],
        })
        .to_string()
    };
    let first = [
        fact("下个月要去东京", "我下个月要去东京", 0),
        fact("周末要去学做东西", "我周末还要去学", 1),
    ];
    let again = [fact("猫今天满三岁", "我家的猫今天满三岁了", 3)];
    // Two on her node, and the last in the inbox.
    let spans = json!({ "spans": [
        { "start": 1, "node": "n1", "gist": "陶艺课" },
        { "start": 3, "node": null, "gist": "猫满三岁" },
    ] });
    let looks = ["takes_back", "neither"].map(|says| json!({ "says": says }).to_string());
    BTreeMap::from([
        (
            "chat_settle",
            [answer(&first, &[0, 1, 2]), answer(&again, &[])].into(),
        ),
        ("take_back_check", looks.into()),
        ("memory_node_place", [spans.to_string()].into()),
    ])
}

fn reading(what: &What) -> Read {
    match what {
        What::LinesBefore { .. } => Read::Lines(Vec::new()),
        What::LinesFrom { .. } => Read::Lines(lines()),
        What::SiteOwner => Read::SiteOwner(None),
        // The first is on a node already, which went into another.
        What::OnNodes { .. } => Read::OnNodes([("0".into(), Some("old".into()))].into()),
        What::Landing { .. } => Read::Landing(Some("trips".into())),
        What::AskedNotToKeep => Read::Asked(Vec::new()),
        What::AwaitingSecondLook { .. } => Read::Waiting(Default::default()),
        What::AboutThem => Read::Memories(Vec::new()),
        What::BroughtToMind { .. } => Read::Brought(Vec::new()),
        What::Nodes { .. } => Read::Nodes(vec![Node {
            id: "clay".into(),
            key: None,
            kind: Kind::Topic,
            name: "陶艺".into(),
            aliases: Vec::new(),
            holds: Vec::new(),
        }]),
        What::SaidOfHerself { .. } => Read::Said(Vec::new()),
        _ => panic!("no read of the port's in a pass"),
    }
}

/// The tape of a pass as it is gone over here.
pub(super) fn taped() -> Tape {
    let mut tape = Tape::with_room(usize::MAX);
    let mut answers = answers();
    let mut deadlines: [Option<Instant>; 2] = [None; 2];
    let zone = Zone::Named(chrono_tz::Asia::Shanghai);
    let (mut state, next) = step::pass(begun());
    let mut open = vec![next];
    loop {
        let now = open.remove(0);
        let lane = now.turn.map(|turn| lane_of(turn.lane));
        let mut got = None;
        let limited = now.within.is_some();
        let mut keep = |wanted, got: Option<Got>| {
            // Let go of in it, and told with what comes after.
            let limited = limited || matches!(wanted, Wanted::LetGoMind);
            tape.kept.push(Kept {
                lane,
                wanted,
                limited,
                got,
            });
        };
        for want in now.wants {
            let (wanted, came) = match want {
                Want::Note { what } => {
                    assert!(what != Note::Judged, "nothing they asked is judged here");
                    continue;
                }
                Want::LetGoMind => {
                    keep(Wanted::LetGoMind, None);
                    continue;
                }
                Want::HoldMind => (Wanted::HoldMind, Got::Mind(true)),
                Want::Write(what) => (Wanted::Write { what, user: OWNER }, Got::Wrote(true)),
                Want::Read(What::KeptUnder { site_owner }) => {
                    assert_eq!(site_owner, None);
                    let audience = audience::private_talk(OWNER, None);
                    got = Some(Got::Read(Read::KeptUnder(audience)));
                    continue;
                }
                Want::StartDeadline {
                    deadline: Deadline::Place,
                    after,
                } => (Wanted::Limit { after }, Got::Started),
                Want::StartDeadline { deadline, after } => {
                    let until = Instant::now() + after;
                    deadlines[deadline as usize] = Some(until);
                    (Wanted::StartDeadline { after, until }, Got::Started)
                }
                Want::LeftUntil { deadline, more } => {
                    let until = deadlines[deadline as usize].unwrap() + more;
                    let left = Got::Left(Duration::from_secs(60));
                    (Wanted::TimeLeft { until }, left)
                }
                Want::Read(What::Now) => (Wanted::Clock, Got::Read(Read::Now(minute(9)))),
                Want::Read(What::HerClock { times }) => {
                    times.iter().for_each(|_| keep(Wanted::Zone(zone), None));
                    let offsets = times.iter().map(|at| reads::offset(*at, zone));
                    got = Some(Got::Read(Read::Offsets(offsets.collect())));
                    continue;
                }
                Want::Read(what) => {
                    let read = reading(&what);
                    (reads::asked_for(&what, OWNER), Got::Read(read))
                }
                Want::Ask(ask) => {
                    let how = host::how(&ask);
                    let wanted = Wanted::Ask {
                        how: how.how(ask.schema_name, &ask.schema),
                        within: how.at_most(),
                        cut_after: ask.cut_after,
                        system: ask.system,
                        input: ask.input,
                    };
                    let answer = answers.get_mut(ask.operation).unwrap().pop_front();
                    (wanted, Got::Answer(Ok(answer.unwrap())))
                }
                Want::TimeLeft | Want::Wait { .. } => panic!("never of this pass"),
            };
            keep(wanted, Some(came.clone()));
            got = Some(came);
        }
        if now.done.is_some() {
            return tape;
        }
        let Ok(mut next) = step::step(&mut state, now.turn, got.unwrap()) else {
            panic!("what was wanted is refused");
        };
        let beside = next.beside.take();
        if next.turn.is_some() || next.done.is_some() {
            open.insert(0, next);
        }
        open.extend(beside.map(|beside| *beside));
    }
}

pub(super) fn held(tape: &Tape, first: step::Lane) -> Replayed {
    replay_pass(tape, OWNER, first, || step::pass(begun()))
}

/// Where a tape spoiled so differs, whichever lane came first.
pub(super) fn differs(spoil: impl FnOnce(&mut Vec<Kept>)) -> Option<(Lane, usize, How)> {
    let mut tape = taped();
    spoil(&mut tape.kept);
    let one = held(&tape, step::Lane::Doubts).differs;
    let other = held(&tape, step::Lane::Again).differs;
    assert_eq!(one, other, "by which came first");
    one.map(|Differs { lane, nth, how }| (lane.unwrap(), nth, how))
}

/// Where on the tape the `nth` (from nought) on `lane` is.
pub(super) fn at(kept: &[Kept], lane: Lane, nth: usize) -> usize {
    let on = (kept.iter().enumerate()).filter(|(_, kept)| kept.lane == Some(lane));
    on.map(|(at, _)| at).nth(nth).unwrap()
}

/// Where what reads `is` is.
fn read(kept: &[Kept], is: impl Fn(&What) -> bool) -> usize {
    (kept.iter())
        .position(|kept| matches!(&kept.wanted, Wanted::Read { what, .. } if is(what)))
        .unwrap()
}

pub(super) fn outcome(replayed: Replayed) -> Outcome {
    match replayed.done {
        Some(Done::Pass(outcome)) => *outcome,
        _ => panic!("not gone over to its end"),
    }
}

/// As it was: the same on each lane and to the same end, whichever came
/// first.
#[test]
fn a_pass_as_it_was_taped_is_the_same_whichever_lane_came_first() {
    let tape = taped();
    let mut ends = Vec::new();
    for first in [step::Lane::Doubts, step::Lane::Again] {
        let replayed = held(&tape, first);
        assert_eq!(replayed.differs, None);
        assert!(!replayed.cut && replayed.other_limits == 0);
        assert_eq!(
            (replayed.beside, &replayed.over_first[..]),
            (1, &[first][..])
        );
        let on = [(Lane::Pass, 37), (Lane::Doubts, 5), (Lane::Again, 1)];
        let on = BTreeMap::from(on.map(|(lane, same)| (Some(lane), same)));
        assert_eq!(replayed.by_lane, on);
        assert_eq!(replayed.notes, [Note::AskedAgain { lines: 1 }]);
        ends.push(outcome(replayed));
    }
    assert!(ends[0] == ends[1] && matches!(ends[0], Ok(Some(_))));
}

/// A read left out, made twice, or of someone else.
#[test]
fn a_read_missing_or_made_again_is_seen() {
    let missing = differs(|kept| {
        kept.remove(read(kept, |what| matches!(what, What::AboutThem)));
    });
    assert_eq!(missing, Some((Lane::Pass, 20, How::AnotherKind)));
    let twice = differs(|kept| {
        let mut again = taped().kept;
        let of = |what: &What| matches!(what, What::AskedNotToKeep);
        let one = again.remove(read(&again, of));
        kept.insert(read(kept, of), one);
    });
    assert_eq!(twice, Some((Lane::Pass, 10, How::AnotherKind)));
    let of_another = differs(|kept| {
        let at = read(kept, |what| matches!(what, What::AboutThem));
        if let Wanted::Read { whose, .. } = &mut kept[at].wanted {
            whose.user = Some(OWNER + 1);
        }
    });
    assert_eq!(of_another, Some((Lane::Pass, 20, How::AskedOtherwise)));
}

/// The time looking once more has is begun where it is, and what is left is
/// seen of it and of no other.
#[test]
fn a_deadline_missing_or_another_is_seen() {
    let missing = differs(|kept| {
        kept.remove(at(kept, Lane::Doubts, 0));
    });
    assert_eq!(missing, Some((Lane::Doubts, 1, How::AnotherKind)));
    let later = differs(|kept| {
        let at = at(kept, Lane::Doubts, 1);
        if let Wanted::TimeLeft { until } = &mut kept[at].wanted {
            *until += Duration::from_secs(1);
        }
    });
    assert_eq!(later, Some((Lane::Doubts, 2, How::AskedOtherwise)));
}

/// What is on one lane is held to that lane, and in its order.
#[test]
fn what_is_asked_out_of_its_order_or_lane_is_seen() {
    let swapped = differs(|kept| {
        let (one, other) = (at(kept, Lane::Doubts, 2), at(kept, Lane::Doubts, 4));
        kept.swap(one, other);
    });
    assert_eq!(swapped, Some((Lane::Doubts, 3, How::AskedOtherwise)));
    let elsewhere = differs(|kept| {
        let again = at(kept, Lane::Again, 0);
        kept[again].lane = Some(Lane::Pass);
    });
    assert_eq!(elsewhere, Some((Lane::Again, 1, How::More)));
    // A fact asked about once more than the core would, and once less.
    let more = differs(|kept| {
        let mut again = taped().kept;
        let one = again.remove(at(&again, Lane::Doubts, 4));
        kept.insert(at(kept, Lane::Doubts, 4) + 1, one);
    });
    assert_eq!(more, Some((Lane::Doubts, 6, How::Less)));
    let less = differs(|kept| {
        kept.remove(at(kept, Lane::Doubts, 4));
    });
    assert_eq!(less, Some((Lane::Doubts, 5, How::More)));
}

/// When an ask is let go of whatever it is doing is seen: later, never, or
/// where it is not to be.
#[test]
fn an_ask_let_go_of_at_another_time_is_seen() {
    let cut = |lane, nth, to: fn(Option<Duration>) -> Option<Duration>| {
        differs(|kept| {
            let at = at(kept, lane, nth);
            let Wanted::Ask { cut_after, .. } = &mut kept[at].wanted else {
                panic!("asked there");
            };
            *cut_after = to(*cut_after);
        })
    };
    assert_eq!(cut(Lane::Doubts, 2, |cut| cut), None);
    let otherwise = |lane, nth| Some((lane, nth, How::AskedOtherwise));
    let later = cut(Lane::Doubts, 2, |cut| {
        Some(cut.unwrap() + Duration::from_millis(1))
    });
    assert_eq!(later, otherwise(Lane::Doubts, 3));
    assert_eq!(cut(Lane::Doubts, 4, |_| None), otherwise(Lane::Doubts, 5));
    let not_to_be = cut(Lane::Again, 0, |_| Some(Duration::from_secs(60)));
    assert_eq!(not_to_be, otherwise(Lane::Again, 1));
}

/// Let go of when its own time was up, looking once more has no answer, and
/// the pass goes on; anything else cut off, the tape ends there.
#[test]
fn an_ask_let_go_of_is_no_end() {
    let mut tape = taped();
    let look = at(&tape.kept, Lane::Doubts, 4);
    tape.kept[look].got = None;
    let replayed = held(&tape, step::Lane::Doubts);
    assert_eq!((replayed.differs, replayed.cut), (None, false));
    assert!(matches!(outcome(replayed), Ok(Some(_))));

    let mut tape = taped();
    let settle = (tape.kept.iter())
        .position(|kept| matches!(kept.wanted, Wanted::Ask { .. }) && !kept.limited)
        .unwrap();
    tape.kept.truncate(settle + 1);
    tape.kept[settle].got = None;
    let replayed = held(&tape, step::Lane::Doubts);
    assert_eq!((replayed.differs, replayed.cut), (None, true));
    assert!(replayed.done.is_none());
}
