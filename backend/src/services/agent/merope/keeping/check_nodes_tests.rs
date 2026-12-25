//! What putting a stretch on her nodes, and how their life stands by it,
//! held to a tape is red for. The tape is made here from what the core itself
//! wants, put on it as the way here would, and then spoiled. No database,
//! and no model.

use std::collections::{BTreeMap, VecDeque};

use myriad_memory::keep::Model;
use myriad_memory::keep::pass::nodes::{
    Begun, Came, Committed, Head, How as Put, Kept as Memory, Of, Outcome, Place, Told, Why,
};
use myriad_memory::keep::pass::{Kind, Node, Read, What, Write};
use myriad_memory::keep::step::{self, Done, Got, Note, Want};
use myriad_merope::topics::GoesUnder;
use myriad_nodes::entries::topic_key;
use myriad_nodes::node_id;
use myriad_nodes::stands::{DueNodeIn, StandingRowIn};
use serde_json::{Value, json};

use super::check_pass_tests::{OWNER, minute};
use super::tape::{Kept, Tape, Wanted};
use super::{Differs, How, Lane, Replayed, host, reads, replay_nodes};
use crate::services::agent::merope::clock::Zone;
use crate::services::agent::merope::memory_nodes::audience;

const BUILD: &str = "memory_standing_build";
const STEP: &str = "memory_standing_step";
/// What her node of trips is kept under, and what is begun again.
const TRIPS: &str = "minted:trips";
const ANOTHER: &str = "minted:another";

fn talk() -> String {
    audience::private_talk(OWNER, None)
}

fn id(key: &str) -> String {
    node_id(&talk(), key).unwrap()
}

fn begun(facts: &[(&str, Option<GoesUnder>)]) -> Begun {
    let facts = (facts.iter()).map(|(fact, topic)| Committed {
        fact: fact.to_string(),
        topic: topic.clone(),
        standing: Default::default(),
    });
    Begun {
        owner: OWNER,
        audience: talk(),
        of: Of::Committed {
            their_key: audience::person_key(&talk(), OWNER),
            facts: facts.collect(),
        },
    }
}

/// The first took the place of what was on her node of trips, whatever is
/// said of it; the second is on a topic forgotten under that name; the third
/// is only about them, who have no node yet; the last goes nowhere.
fn four() -> Begun {
    begun(&[
        ("下个月去东京", Some(GoesUnder::Nowhere)),
        (
            "周末学陶艺",
            Some(GoesUnder::New {
                name: "陶艺".into(),
                aliases: Vec::new(),
            }),
        ),
        ("住在上海", Some(GoesUnder::AboutThem)),
        ("今天很累", Some(GoesUnder::Nowhere)),
    ])
}

fn place(how: Put, node: Option<String>) -> Place {
    Place { how, node }
}

/// What a host that keeps nothing reads: where each is put once is told of
/// the second time it is asked.
fn reading(what: &What, asked: &mut BTreeMap<String, usize>) -> Read {
    let folded = || {
        let entry = json!({ "row": "r0", "text": "去过京都", "refs": ["memory:m0"] });
        json!({ "entries": [entry], "standing": {} })
    };
    match what {
        What::KeptAboutThem => {
            let texts = ["下个月去东京", "周末学陶艺", "住在上海", "今天很累"];
            let one = |(text, nth): (&str, usize)| Memory {
                id: format!("m{nth}"),
                text: text.into(),
                for_good: true,
                hers: false,
            };
            Read::Kept(texts.into_iter().zip(1..).map(one).collect())
        }
        What::PlaceBefore { memory } => {
            Read::Place((memory == "m1").then(|| place(Put::Node, Some(id(TRIPS)))))
        }
        What::PlaceOf { memory } => {
            let times = asked.entry(memory.clone()).or_default();
            *times += 1;
            Read::Place((*times > 1).then(|| match memory.as_str() {
                "m1" => place(Put::Node, Some(id(TRIPS))),
                "m2" => place(Put::Node, Some(id(ANOTHER))),
                "m3" => place(Put::About, Some(id(&audience::person_key(&talk(), OWNER)))),
                _ => place(Put::Nowhere, None),
            }))
        }
        What::Nodes { .. } => Read::Nodes(vec![Node {
            id: id(TRIPS),
            key: Some(TRIPS.into()),
            kind: Kind::Topic,
            name: "旅行".into(),
            aliases: Vec::new(),
            holds: Vec::new(),
        }]),
        What::Landing { node, .. } => Read::Landing((*node == id(TRIPS)).then(|| node.clone())),
        What::FoldedNode { node, .. } => {
            let forgotten = id(&topic_key(&talk(), "陶艺").unwrap());
            Read::FoldedNode((*node == id(TRIPS) || *node == forgotten).then(folded))
        }
        What::FoldedNodes { nodes, .. } => {
            let there = nodes.iter().filter(|node| **node == id(TRIPS));
            Read::FoldedNodes(there.map(|node| (node.clone(), folded())).collect())
        }
        What::Heads { .. } => Read::Heads(vec![Head {
            id: id(TRIPS),
            key: Some(TRIPS.into()),
            kind: Some("topic".into()),
            name: Some("旅行".into()),
            aliases: Vec::new(),
            status: "active".into(),
        }]),
        // One of hers stands on all but the first.
        What::StandingOn { nodes, .. } => {
            let stands = |node: &String| DueNodeIn {
                node: node.clone(),
                standing: match *node == id(TRIPS) {
                    true => Vec::new(),
                    false => vec![StandingRowIn {
                        author: "her".into(),
                        item: None,
                    }],
                },
            };
            Read::StandingOn(nodes.iter().map(stands).collect())
        }
        What::StillHeld { memories } => Read::Held(memories.iter().cloned().collect()),
        What::LearnedOn { memories } => {
            let learned = memories.iter().map(|memory| (memory.clone(), minute(0)));
            Read::Learned(learned.collect())
        }
        What::RemindedOf { .. } => Read::Reminded(Vec::new()),
        What::TheirName => Read::TheirName("若溪".into()),
        What::NewTopicKey => Read::TopicKey(ANOTHER.into()),
        What::SyncNow => Read::Sync(myriad_nodes::Sync::Shared),
        _ => panic!("never read for this"),
    }
}

/// The first ask of it fails, and is asked again.
fn answers() -> BTreeMap<&'static str, VecDeque<Result<String, Model>>> {
    let built = json!({ "items": [{ "whose": "them", "text": "常去京都", "because": [1] }] });
    let whose: Vec<Value> = (1..=4)
        .map(|fact| json!({ "fact": fact, "whose": "them" }))
        .collect();
    let nothing = json!({ "whose": whose, "set": [], "end": [], "add": [] });
    BTreeMap::from([
        (BUILD, [Err(Model::Timeout), Ok(built.to_string())].into()),
        (STEP, [Ok(nothing.to_string())].into()),
    ])
}

/// The tape of it as it is gone over here.
fn taped(begun: Begun) -> Tape {
    let mut tape = Tape::with_room(usize::MAX);
    let (mut answers, mut asked) = (answers(), BTreeMap::new());
    let zone = Zone::Named(chrono_tz::Asia::Shanghai);
    let (mut state, mut now) = step::nodes(begun).expect("of a private talk");
    loop {
        let mut got = None;
        let mut keep = |wanted, got: Option<Got>| {
            tape.kept.push(Kept {
                lane: Some(Lane::Nodes),
                wanted,
                limited: false,
                got,
            });
        };
        for want in now.wants {
            let (wanted, came) = match want {
                Want::Note {
                    what: Note::Nodes(told),
                } => {
                    keep(Wanted::Told(told), None);
                    continue;
                }
                Want::LetGoMind => {
                    keep(Wanted::LetGoMind, None);
                    continue;
                }
                Want::HoldMind => (Wanted::HoldMind, Got::Mind(true)),
                Want::Wait { long } => (Wanted::Wait { long }, Got::Waited),
                Want::Write(what) => {
                    let came = match &what {
                        Write::PutOnNodes { rows, .. } => Got::WroteRows(rows.len()),
                        _ => Got::Wrote(true),
                    };
                    (Wanted::Write { what, user: OWNER }, came)
                }
                Want::Read(What::HerClock { times }) => {
                    times.iter().for_each(|_| keep(Wanted::Zone(zone), None));
                    let offsets = times.iter().map(|at| reads::offset(*at, zone));
                    got = Some(Got::Read(Read::Offsets(offsets.collect())));
                    continue;
                }
                Want::Read(what) => {
                    let read = reading(&what, &mut asked);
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
                    (wanted, Got::Answer(answer.unwrap()))
                }
                _ => panic!("never of this"),
            };
            keep(wanted, Some(came.clone()));
            got = Some(came);
        }
        if now.done.is_some() {
            return tape;
        }
        let Ok(next) = step::step(&mut state, now.turn, got.unwrap()) else {
            panic!("what was wanted is refused");
        };
        now = next;
    }
}

fn held(tape: &Tape, begun: Begun) -> Replayed {
    let begin = || step::nodes(begun).expect("of a private talk");
    replay_nodes(tape, OWNER, begin)
}

/// Where [`four`]'s tape spoiled so differs.
fn differs(spoil: impl FnOnce(&mut Vec<Kept>)) -> Option<(usize, How)> {
    let mut tape = taped(four());
    spoil(&mut tape.kept);
    let differs = held(&tape, four()).differs;
    differs.map(|Differs { lane, nth, how }| {
        assert_eq!(lane, Some(Lane::Nodes));
        (nth, how)
    })
}

fn outcome(replayed: Replayed) -> Outcome {
    match replayed.done {
        Some(Done::Nodes(outcome)) => *outcome,
        _ => panic!("not gone over to its end"),
    }
}

/// Where the first `is` is.
fn at(kept: &[Kept], is: impl Fn(&Wanted) -> bool) -> usize {
    kept.iter().position(|kept| is(&kept.wanted)).unwrap()
}

fn reads_it(is: impl Fn(&What) -> bool) -> impl Fn(&Wanted) -> bool {
    move |wanted| matches!(wanted, Wanted::Read { what, .. } if is(what))
}

fn writes_it(is: impl Fn(&Write) -> bool) -> impl Fn(&Wanted) -> bool {
    move |wanted| matches!(wanted, Wanted::Write { what, .. } if is(what))
}

/// The write that puts `memory` somewhere.
fn puts(memory: &'static str) -> impl Fn(&Wanted) -> bool {
    writes_it(move |what| match what {
        Write::PutOnNodes { placements, .. } => {
            placements.iter().any(|placed| placed.memory == memory)
        }
        _ => false,
    })
}

/// As it was: the same, and to the same end.
#[test]
fn what_was_put_on_her_nodes_as_it_was_taped_is_the_same() {
    let tape = taped(four());
    let all = tape.kept.len();
    let replayed = held(&tape, four());
    assert_eq!(replayed.differs, None);
    assert!(!replayed.cut && replayed.other_limits == 0);
    assert_eq!((replayed.same, replayed.beside), (counted(&tape), 0));
    assert!(all > 30, "gone over to its end");
    let (operation, asked) = (BUILD, 1);
    let again = Note::Nodes(Told::AskedAgain { operation, asked });
    assert_eq!(replayed.notes, [again]);
    // What was built, and what took the place of something, in its own words.
    let came = Came {
        placed: 4,
        written: Ok(2),
    };
    assert_eq!(outcome(replayed), Ok(came));
}

/// How many things on `tape` the core wants: her zone is asked of here for
/// each time of one want.
fn counted(tape: &Tape) -> usize {
    let zone = |kept: &&Kept| matches!(kept.wanted, Wanted::Zone(_));
    let kept = &tape.kept;
    let first =
        |(nth, _): &(usize, &Kept)| *nth == 0 || !matches!(kept[*nth - 1].wanted, Wanted::Zone(_));
    let zones = kept.iter().enumerate().filter(|(_, one)| zone(one));
    kept.iter().filter(|one| !zone(one)).count() + zones.filter(first).count()
}

/// What stands is built, and only then are her nodes read for the step after
/// it: that read made before what was built is written is not the same.
#[test]
fn what_is_read_before_what_was_built_is_written_is_seen() {
    let is_build =
        |what: &Write| matches!(what, Write::PutOnNodes { unless_built, .. } if *unless_built);
    let before = differs(|kept| {
        let built = at(kept, writes_it(is_build));
        let next = kept[built..]
            .iter()
            .position(|kept| reads_it(|what| matches!(what, What::Heads { .. }))(&kept.wanted))
            .unwrap();
        let heads = kept.remove(built + next);
        kept.insert(built, heads);
    });
    assert!(matches!(before, Some((_, How::AnotherKind))), "{before:?}");
    // Where a memory is put, read before it is.
    let not_yet = differs(|kept| {
        let put = at(kept, puts("m2"));
        let on = at(
            kept,
            reads_it(|what| matches!(what, What::StandingOn { .. })),
        );
        let again = kept.remove(on - 4);
        kept.insert(put, again);
    });
    assert!(
        matches!(not_yet, Some((_, How::AnotherKind))),
        "{not_yet:?}"
    );
}

/// What goes nowhere could not be written, and yet it went on.
#[test]
fn going_on_where_what_goes_nowhere_is_not_written_is_seen() {
    let mut nowhere = 0;
    let went_on = differs(|kept| {
        nowhere = at(kept, puts("m4"));
        kept[nowhere].got = Some(Got::Wrote(false));
    });
    let seen = went_on.expect("it ends there");
    assert_eq!(seen.1, How::AnotherKind);
    // And as it is to be: her mind let go of, and nothing after.
    let mut tape = taped(four());
    tape.kept[nowhere].got = Some(Got::Wrote(false));
    tape.kept.drain(nowhere + 1..tape.kept.len() - 1);
    let replayed = held(&tape, four());
    assert_eq!(replayed.differs, None);
    assert_eq!(outcome(replayed), Err(Why::Failed));
}

/// What took the place of something is put where that was.
#[test]
fn what_took_the_place_of_another_put_elsewhere_is_seen() {
    let elsewhere = differs(|kept| {
        let at = at(kept, puts("m1"));
        let Wanted::Write {
            what: Write::PutOnNodes { placements, .. },
            ..
        } = &mut kept[at].wanted
        else {
            panic!("put there");
        };
        placements[0].at = place(Put::Node, Some(id(ANOTHER)));
    });
    assert!(
        matches!(elsewhere, Some((_, How::AskedOtherwise))),
        "{elsewhere:?}"
    );
    // Where that was, never asked: it goes where it is said to.
    let not_asked = differs(|kept| {
        kept.remove(at(
            kept,
            reads_it(|what| matches!(what, What::PlaceBefore { .. })),
        ));
    });
    assert_eq!(not_asked, Some((3, How::AskedOtherwise)));
}

/// With nothing kept, what was taken back goes from there all the same.
#[test]
fn a_stretch_that_kept_nothing_and_took_nothing_back_there_is_seen() {
    let is = |what: &Write| matches!(what, Write::TakenBack { .. });
    let mut tape = taped(begun(&[]));
    let replayed = held(&tape, begun(&[]));
    assert_eq!(replayed.differs, None);
    let nothing = Came {
        placed: 0,
        written: Ok(0),
    };
    assert_eq!(outcome(replayed), Ok(nothing));
    let gone = at(&tape.kept, writes_it(is));
    tape.kept.remove(gone);
    let differs = held(&tape, begun(&[])).differs.expect("it is wanted");
    assert_eq!((differs.nth, differs.how), (gone + 1, How::AnotherKind));
}

/// What is told, and where; and how long is waited.
#[test]
fn something_else_told_or_another_wait_is_seen() {
    let told = |wanted: &Wanted| matches!(wanted, Wanted::Told(_));
    let never = differs(|kept| {
        kept.remove(at(kept, told));
    });
    assert!(matches!(never, Some((_, How::AnotherKind))), "{never:?}");
    let otherwise = differs(|kept| {
        let at = at(kept, told);
        let (operation, asked) = (BUILD, 2);
        kept[at].wanted = Wanted::Told(Told::AskedAgain { operation, asked });
    });
    assert!(
        matches!(otherwise, Some((_, How::AskedOtherwise))),
        "{otherwise:?}"
    );
    let sooner = differs(|kept| {
        let at = at(kept, |wanted| matches!(wanted, Wanted::Wait { .. }));
        let Wanted::Wait { long } = &mut kept[at].wanted else {
            panic!("waited there");
        };
        *long /= 2;
    });
    assert!(
        matches!(sooner, Some((_, How::AskedOtherwise))),
        "{sooner:?}"
    );
}

/// Her mind is held first, and let go of last.
#[test]
fn her_mind_let_go_of_otherwise_is_seen() {
    let is = |wanted: &Wanted| matches!(wanted, Wanted::LetGoMind);
    let sooner = differs(|kept| {
        let let_go = kept.remove(at(kept, is));
        kept.insert(3, let_go);
    });
    assert_eq!(sooner, Some((4, How::AnotherKind)));
    let never = differs(|kept| {
        kept.remove(at(kept, is));
    });
    assert!(matches!(never, Some((_, How::More))), "{never:?}");
}

/// More than the core wants, or of another's talk.
#[test]
fn something_more_or_of_someone_else_is_seen() {
    let more = differs(|kept| {
        let mut again = taped(four()).kept;
        kept.push(again.remove(1));
    });
    assert!(matches!(more, Some((_, How::Less))), "{more:?}");
    let of_another = differs(|kept| {
        let at = at(kept, puts("m3"));
        let Wanted::Write { user, .. } = &mut kept[at].wanted else {
            panic!("put there");
        };
        *user += 1;
    });
    assert!(
        matches!(of_another, Some((_, How::AskedOtherwise))),
        "{of_another:?}"
    );
}
