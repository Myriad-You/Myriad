//! What placing a stretch held to a tape is red for: the tape of
//! `check_pass_tests`, spoiled where its pass is put on her nodes; and her
//! mind, where the core's steps break. No database, and no model.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use myriad_memory::keep::pass::{NotPlaced, Read, Write};
use myriad_memory::keep::step::{self, Got, Next, Note, Want};

use super::check_pass_tests::{OWNER, at, begun, differs, held, minute, outcome, taped};
use super::tape::{Kept, Tape, Wanted};
use super::{How, Lane, run_pass};
use crate::services::her_log::pen;

/// Where on the lane it is, from nought: its time begun, each thing in it,
/// and her mind let go of.
const LIMIT: usize = 4;
const ON_NODES: usize = 5;
const LANDING: usize = 6;
const HOLD: usize = 7;
const ASKED: usize = 8;
const NODES: usize = 9;
const ASK: usize = 10;
const CLOCK: usize = 11;
const WRITE: usize = 13;
const LET_GO: usize = 14;

fn told(wanted: Wanted) -> Kept {
    Kept {
        lane: Some(Lane::Pass),
        wanted,
        limited: false,
        got: None,
    }
}

fn later(from: i64, until: i64) -> Kept {
    let what = Write::PlaceLater {
        from: minute(from),
        until: minute(until),
    };
    let wanted = Wanted::Write { what, user: OWNER };
    Kept {
        got: Some(Got::Wrote(true)),
        ..told(wanted)
    }
}

/// What is on the tape of placing from `from` on, taken out and `instead`
/// put there; the pass goes on after it.
fn instead(kept: &mut Vec<Kept>, from: usize, instead: Vec<Kept>) {
    let (from, to) = (at(kept, Lane::Pass, from), at(kept, Lane::Pass, LET_GO));
    drop(kept.splice(from..=to, instead));
}

/// Cut off at the `nth` on the lane: as the way here has it on its tape.
fn cut_off_at(kept: &mut Vec<Kept>, nth: usize) {
    let cut = at(kept, Lane::Pass, nth);
    kept[cut].got = None;
    let mut then = Vec::new();
    if nth > HOLD {
        then.push(told(Wanted::LetGoMind));
    }
    then.push(told(Wanted::CutOff));
    then.push(told(Wanted::NotPlaced(NotPlaced::OutOfTime)));
    then.push(later(0, 3));
    instead(kept, nth + 1, then);
}

fn spoiled(spoil: impl FnOnce(&mut Vec<Kept>)) -> Tape {
    let mut tape = taped();
    spoil(&mut tape.kept);
    tape
}

fn pass(nth: usize, how: How) -> Option<(Lane, usize, How)> {
    Some((Lane::Pass, nth + 1, how))
}

/// Cut off at anything it waits for, all of it is placed later, and the pass
/// goes on.
#[test]
fn cut_off_as_its_time_is_up_it_goes_on() {
    for nth in [ON_NODES, LANDING, ASKED, NODES, ASK, WRITE] {
        let tape = spoiled(|kept| cut_off_at(kept, nth));
        let replayed = held(&tape, step::Lane::Doubts);
        assert_eq!((replayed.differs, replayed.cut), (None, false), "{nth}");
        let why = NotPlaced::OutOfTime;
        let notes = [Note::NotPlaced { why }, Note::AskedAgain { lines: 1 }];
        assert_eq!(replayed.notes, notes);
        assert!(matches!(outcome(replayed), Ok(Some(_))));
    }
}

/// How long it has, what is asked for in it, and that it was cut off.
#[test]
fn another_time_to_place_it_in_is_seen() {
    let longer = differs(|kept| {
        let at = at(kept, Lane::Pass, LIMIT);
        let Wanted::Limit { after } = &mut kept[at].wanted else {
            panic!("its time begun there");
        };
        *after += Duration::from_millis(1);
    });
    assert_eq!(longer, pass(LIMIT, How::AskedOtherwise));
    let none = differs(|kept| {
        kept.remove(at(kept, Lane::Pass, LIMIT));
        kept.iter_mut().for_each(|kept| kept.limited = false);
    });
    assert_eq!(none, pass(LIMIT, How::AnotherKind));
    // Something in it asked for out of it, and out of it, in it.
    for nth in [ON_NODES, ASK, CLOCK, WRITE, LET_GO + 1] {
        let of_another_time = differs(|kept| {
            let at = at(kept, Lane::Pass, nth);
            kept[at].limited ^= true;
        });
        assert_eq!(of_another_time, pass(nth, How::AskedOtherwise), "{nth}");
    }
    // Not come, and nothing said of its time being up.
    let not_said = differs(|kept| {
        cut_off_at(kept, ASK);
        kept.remove(at(kept, Lane::Pass, ASK + 2));
    });
    assert_eq!(not_said, pass(ASK, How::AnotherKind));
    let not_cut_off = differs(|kept| {
        let at = at(kept, Lane::Pass, LET_GO);
        kept.insert(at + 1, told(Wanted::CutOff));
    });
    assert_eq!(not_cut_off, pass(LET_GO + 1, How::AnotherKind));
}

/// Her mind is held where it is, and let go of where it is: before what is
/// placed later is written, whatever came of it.
#[test]
fn her_mind_held_otherwise_is_seen() {
    let not_held = differs(|kept| {
        kept.remove(at(kept, Lane::Pass, HOLD));
    });
    assert_eq!(not_held, pass(HOLD, How::AnotherKind));
    let never_let_go = differs(|kept| {
        kept.remove(at(kept, Lane::Pass, LET_GO));
    });
    assert_eq!(never_let_go, pass(LET_GO, How::AnotherKind));
    let before_it_is_written = differs(|kept| {
        let (write, let_go) = (at(kept, Lane::Pass, WRITE), at(kept, Lane::Pass, LET_GO));
        kept.swap(write, let_go);
    });
    assert_eq!(before_it_is_written, pass(WRITE, How::AnotherKind));
    let still_held = differs(|kept| {
        cut_off_at(kept, ASK);
        kept.remove(at(kept, Lane::Pass, ASK + 1));
    });
    assert_eq!(still_held, pass(ASK, How::AnotherKind));
    let after_it_is_put_off = differs(|kept| {
        cut_off_at(kept, ASK);
        let let_go = kept.remove(at(kept, Lane::Pass, ASK + 1));
        kept.insert(at(kept, Lane::Pass, ASK + 3) + 1, let_go);
    });
    assert_eq!(after_it_is_put_off, pass(ASK, How::AnotherKind));
}

/// What is put on her nodes, and in the inbox, and whose.
#[test]
fn something_else_written_is_seen() {
    type Spoil = fn(&mut Write, &mut i32);
    let spoils: [Spoil; 6] = [
        |_, user| *user += 1,
        |what, _| {
            if let Write::OnNodes { audience, .. } = what {
                audience.push('1')
            }
        },
        |what, _| {
            if let Write::OnNodes { rows, .. } = what {
                rows[0].node.push('1')
            }
        },
        |what, _| {
            if let Write::OnNodes { rows, .. } = what {
                rows[0].body["text"] = "别的".into();
            }
        },
        |what, _| {
            if let Write::OnNodes { inbox, .. } = what {
                inbox[0].day = "2026-09-20".into();
            }
        },
        |what, _| {
            if let Write::OnNodes { inbox, .. } = what {
                inbox.clear()
            }
        },
    ];
    for (nth, spoil) in spoils.into_iter().enumerate() {
        let otherwise = differs(|kept| {
            let at = at(kept, Lane::Pass, WRITE);
            let Wanted::Write { what, user } = &mut kept[at].wanted else {
                panic!("written there");
            };
            spoil(what, user);
        });
        assert_eq!(otherwise, pass(WRITE, How::AskedOtherwise), "{nth}");
    }
}

/// What failed, and what only was not answered, are two things: what is
/// placed later, and what is said of it.
#[test]
fn the_two_ways_of_not_placing_it_are_not_the_same() {
    // Not read: all of it.
    let failed = |why: NotPlaced, from: i64| {
        differs(|kept| {
            let nodes = at(kept, Lane::Pass, NODES);
            kept[nodes].got = Some(Got::Read(Read::Failed));
            let then = vec![
                told(Wanted::LetGoMind),
                told(Wanted::NotPlaced(why)),
                later(from, 3),
            ];
            instead(kept, NODES + 1, then);
        })
    };
    assert_eq!(failed(NotPlaced::Failed, 0), None);
    let refused = NotPlaced::Refused("a rule".into());
    assert_eq!(failed(refused, 0), pass(NODES + 2, How::AskedOtherwise));
    let of_the_new = failed(NotPlaced::Failed, 1);
    assert_eq!(of_the_new, pass(NODES + 3, How::AskedOtherwise));
    // Not answered: what is new, and nothing said.
    let not_answered = |more: Vec<Kept>, from: i64| {
        differs(|kept| {
            let ask = at(kept, Lane::Pass, ASK);
            let timeout = myriad_memory::keep::Model::Timeout;
            kept[ask].got = Some(Got::Answer(Err(timeout)));
            let mut then = more;
            then.push(told(Wanted::LetGoMind));
            then.push(later(from, 3));
            instead(kept, ASK + 1, then);
        })
    };
    assert_eq!(not_answered(Vec::new(), 1), None);
    let all = not_answered(Vec::new(), 0);
    assert_eq!(all, pass(ASK + 2, How::AskedOtherwise));
    let said = vec![told(Wanted::NotPlaced(NotPlaced::Failed))];
    assert_eq!(not_answered(said, 1), pass(ASK + 1, How::AnotherKind));
}

/// Where a step does not take what it is given, the host says so, and
/// nothing comes of it: her mind, held then, is held no more.
#[tokio::test]
async fn her_mind_is_let_go_of_where_a_step_does_not_fit() {
    let db = sea_orm::DatabaseConnection::default();
    let (state, first) = step::pass(begun());
    // Another is wanted there: what comes of this is refused.
    let next = Next {
        wants: vec![
            Want::HoldMind,
            Want::Note {
                what: Note::AskedAgain { lines: 0 },
            },
        ],
        ..first
    };
    let holding = AtomicUsize::new(0);
    let told = |_: Note| holding.store(pen::thinking(), Ordering::Relaxed);
    let gone = run_pass(&db, OWNER, (state, next), &told).await;
    let why = gone.err().expect("refused").to_string();
    assert_eq!(
        why,
        "the steps went astray: what was got is not what was wanted"
    );
    assert_eq!(holding.load(Ordering::Relaxed), 1);
    assert_eq!(pen::thinking(), 0);
}
