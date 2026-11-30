//! The P3 ablations: what each layer of her memory buys, found by running
//! the bench with that layer taken out. Each is a switch of the bench's
//! own, read where the bench calls production, and off unless set to `1`:
//! off, the bench calls what it always called, in the same order, and its
//! report is the same, byte for byte. Production reads none of them.
//!
//! - `MEROPE_MEMORY_BENCH_NO_NODES=1`: nothing is put on her nodes. A
//!   stretch is not cut onto them before it is gone over (so going over is
//!   offered no topics), what it kept is not put on them (nor, so, how
//!   their life stands: that is written there), and her upkeep neither
//!   sorts onto them nor goes over them. A private talk is still gone over
//!   from what was said, as production goes over one; answering reads her
//!   nodes as production does, and finds none.
//! - `MEROPE_MEMORY_BENCH_NO_NIGHTLY=1`: her nodes are not gone over at
//!   night (`memory_nodes::upkeep::run`). What going over placed nowhere is
//!   still sorted onto them, as production's hourly upkeep sorts it.
//! - `MEROPE_MEMORY_BENCH_NO_STANDING=1`: she answers without 「现在」, how
//!   their life stands: it is taken off her nodes as they are read for an
//!   answer, so it is neither shown every time nor among a node's lines,
//!   and what it would have stood for is shown as the facts it is
//!   (`MEROPE_MEMORY_BENCH_STANDING` is not read either). Only at answer
//!   time: while the talks are lived it is still built, and paid for, as
//!   production builds it, and kept on her nodes. The bench cannot keep
//!   production from building it without going around production's own
//!   functions, so this arm costs what a run with every layer in costs.
//! - `MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE=1`: going over a private talk
//!   keeps a lasting fact whether or not its evidence is found in their
//!   words. It is production's own going over
//!   (`chat_remember::settle_raw::go_over`), every step of it, reading the
//!   answer with the core's reading without the gate
//!   (`settle_raw::parse_raw_settle_without_evidence_gate`, there only in
//!   test builds). What keeps nothing whatever its evidence still keeps
//!   nothing: words they passed on, and their moves in a game. Only the
//!   settle way goes over a private talk so (`MEROPE_MEMORY_BENCH_WAY=
//!   settle`); noting line by line (the other way) refuses to run with it.
//!   A group is still noted line by line, with its gate.
//!
//! With any of them on, nothing kept by another run is taken up unless it
//! was written under the same (a background snapshot never is: it does not
//! say what it was written under).

use serde::Serialize;

use super::super::memory_nodes::context::NodeTurn;

/// Which layers are taken out of this run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ablation {
    pub(super) no_nodes: bool,
    pub(super) no_nightly: bool,
    pub(super) no_standing: bool,
    pub(super) no_evidence_gate: bool,
}

tokio::task_local! {
    /// What a test sets instead of the environment.
    static SET: Ablation;
}

/// This run's: as a test set it, else as the environment says.
pub(super) fn current() -> Ablation {
    SET.try_with(|set| *set).unwrap_or_else(|_| {
        let on = |name: &str| std::env::var(name).is_ok_and(|value| value.trim() == "1");
        Ablation {
            no_nodes: on("MEROPE_MEMORY_BENCH_NO_NODES"),
            no_nightly: on("MEROPE_MEMORY_BENCH_NO_NIGHTLY"),
            no_standing: on("MEROPE_MEMORY_BENCH_NO_STANDING"),
            no_evidence_gate: on("MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE"),
        }
    })
}

/// Whether going over a private talk is read without the evidence gate
/// (`chat_remember::settle_raw`, test builds only).
pub(in super::super) fn without_evidence_gate() -> bool {
    current().no_evidence_gate
}

/// `work` run with the evidence gate alone taken out: for the tests of
/// where production reads it (`chat_remember::settle_raw`).
pub(in super::super) async fn with_no_evidence_gate<F: std::future::Future>(
    work: F,
) -> F::Output {
    let set = Ablation {
        no_evidence_gate: true,
        ..Default::default()
    };
    with(set, work).await
}

/// `work` run with `set` as this run's, whatever the environment says.
pub(super) async fn with<F: std::future::Future>(set: Ablation, work: F) -> F::Output {
    SET.scope(set, work).await
}

impl Ablation {
    /// Whether any layer is taken out.
    pub(super) fn any(self) -> bool {
        self != Self::default()
    }

    /// What a report says of it: nothing when no layer is taken out, so a
    /// run without one reports as it always did.
    pub(super) fn label(self) -> Option<serde_json::Value> {
        self.any().then(|| serde_json::json!(self))
    }

    /// What a report says beside the ablation, so its numbers are read
    /// for what they are: nothing when none of this applies.
    pub(super) fn notes(self) -> Vec<&'static str> {
        let mut notes = Vec::new();
        if self.no_standing {
            notes.push(
                "noStanding takes 「现在」 out only at answer time: while the talks were lived it \
                 was still built, paid for and kept on her nodes, as production builds it",
            );
        }
        if self.no_evidence_gate {
            notes.push(
                "noEvidenceGate takes the gate out of going over a private talk only: words \
                 passed on and moves of a game still keep nothing, and a group is still noted \
                 line by line with its gate",
            );
        }
        notes
    }

    /// Writing kept by another run, `under` the ablation its row says (none
    /// when every layer was in), taken up by this one: only under the same.
    /// What was kept already has, or lacks, what a layer writes, whatever
    /// this run takes out, so it would be scored as one ablation and
    /// labelled another.
    pub(super) fn takes_up(self, under: Option<&serde_json::Value>, what: &str) {
        let now = self.label();
        assert!(
            under == now.as_ref(),
            "{what} was written under the ablation {under:?}, and this run takes out {now:?}: \
             write it again under this run's, or run as it was written"
        );
    }

    /// A background kept by another run (`MEROPE_MEMORY_BENCH_SNAPSHOT`, or
    /// `_RESUME` to write on from), taken up by this one: not with a layer
    /// taken out, since a snapshot does not say what it was written under.
    pub(super) fn takes_up_background(self, kept: Option<&str>, resume: Option<&str>) {
        if let Some(name) = kept.or(resume).filter(|_| self.any()) {
            panic!(
                "the background {name} does not say what it was written under, and this run \
                 takes out {:?}: write the background again under it",
                self.label()
            );
        }
    }

    /// A turn about to be noted line by line (the bench's way that is not
    /// settle): the evidence gate is taken out only where a private talk is
    /// gone over from what was said, so a run without it is refused here,
    /// before anything is asked, rather than scored with the gate and
    /// labelled without it.
    pub(super) fn notes_line_by_line(self) {
        assert!(
            !self.no_evidence_gate,
            "the evidence gate is taken out only in going over a private talk: run \
             MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE=1 with MEROPE_MEMORY_BENCH_WAY=settle"
        );
    }

    /// Her nodes as read for an answer, without how their life stands when
    /// it is taken out: off every node's head, and what was kept beside it.
    pub(super) fn read(self, mut nodes: NodeTurn) -> NodeTurn {
        if self.no_standing {
            for node in &mut nodes.shown.nodes {
                without_standing(&mut node.head);
            }
            nodes.shown.stood.clear();
            nodes.shown.grounds.clear();
            nodes.shown.kept.clear();
        }
        nodes
    }
}

/// Each layer taken out on its own, the evidence gate too.
pub(super) fn each_alone() -> [Ablation; 4] {
    let none = Ablation::default();
    [
        Ablation {
            no_nodes: true,
            ..none
        },
        Ablation {
            no_nightly: true,
            ..none
        },
        Ablation {
            no_standing: true,
            ..none
        },
        Ablation {
            no_evidence_gate: true,
            ..none
        },
    ]
}

/// A node's head without how things stand on it: everything that reads
/// 「现在」 off her nodes reads it from there.
fn without_standing(head: &mut serde_json::Value) {
    if let Some(head) = head.as_object_mut() {
        head.remove("standing");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// None of them is on unless set to `1`, and a test's setting is what
    /// is read, whatever the environment says.
    #[tokio::test]
    async fn every_layer_is_in_unless_taken_out() {
        let none = with(Ablation::default(), async { current() }).await;
        assert_eq!(none, Ablation::default());
        assert!(!none.any());
        assert_eq!(none.label(), None);
        let standing = Ablation {
            no_standing: true,
            ..Default::default()
        };
        assert_eq!(with(standing, async { current() }).await, standing);
        assert!(standing.any());
        assert_eq!(
            standing.label(),
            Some(serde_json::json!({
                "noNodes": false, "noNightly": false, "noStanding": true, "noEvidenceGate": false
            }))
        );
        let gate = Ablation {
            no_evidence_gate: true,
            ..Default::default()
        };
        assert!(with(gate, async { without_evidence_gate() }).await);
        assert!(!with(standing, async { without_evidence_gate() }).await);
        assert_eq!(gate.label().unwrap()["noEvidenceGate"], true);
    }

    /// With any layer taken out, the evidence gate too, no background
    /// snapshot is taken up, to ask from or to write on from; with every
    /// layer in, one is.
    #[test]
    fn no_snapshot_is_taken_up_with_any_layer_taken_out() {
        for set in each_alone() {
            for (kept, resume) in [(Some("kept"), None), (None, Some("resume"))] {
                let taken = std::panic::catch_unwind(|| set.takes_up_background(kept, resume));
                assert!(taken.is_err(), "{set:?} took up {kept:?} {resume:?}");
            }
            set.takes_up_background(None, None);
        }
        Ablation::default().takes_up_background(Some("kept"), None);
        Ablation::default().takes_up_background(None, Some("resume"));
    }

    /// Noting line by line has no evidence gate to take out: a run asking
    /// for it so is refused; with any other layer taken out it is not.
    #[test]
    fn noting_line_by_line_refuses_to_run_without_the_evidence_gate() {
        for set in each_alone() {
            let noted = std::panic::catch_unwind(|| set.notes_line_by_line());
            assert_eq!(noted.is_err(), set.no_evidence_gate, "{set:?}");
        }
    }

    /// Taken out, how things stand goes from a head and nothing else does.
    #[test]
    fn standing_taken_out_leaves_the_rest_of_a_head() {
        let mut head = serde_json::json!({
            "summary": "常去爬山",
            "standing": {"them-1": {"value": {"text": "每周去两次健身房"}}},
            "open": {"o1": {"text": "膝盖还疼"}},
        });
        without_standing(&mut head);
        assert_eq!(
            head,
            serde_json::json!({"summary": "常去爬山", "open": {"o1": {"text": "膝盖还疼"}}})
        );
        let mut none = serde_json::json!(null);
        without_standing(&mut none);
        assert_eq!(none, serde_json::json!(null));
    }
}
