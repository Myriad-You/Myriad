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
//! - `MEROPE_MEMORY_BENCH_NO_CUES=1`: the step that thinks what to look for
//!   is left out. Nothing is asked of the judge for it, cues kept by an
//!   earlier run are not used, and recall has the message alone; so the
//!   answer given when production would wait for cues (`gated`) is the one
//!   given without (`wide`).
//! - `MEROPE_MEMORY_BENCH_MEANING_ONLY=1`: the embedding model alone picks
//!   what comes to mind for a message (`memory::meaning::bench`): every
//!   memory is given its vector first, then the closest by cosine, nothing
//!   by words, spread, priming or recency. Recall without a message goes
//!   on as it always does. A recall where some memory or the query got no
//!   vector is counted as a failed call (`spent::because`).
//! - `MEROPE_MEMORY_BENCH_FILL_MEANING=1`: takes nothing out. Every memory
//!   recall goes through is given its vector before it goes on, as the
//!   site gives them behind its replies (a bench has no process database
//!   to do that through, so without it they never get one). It changes
//!   what recall finds, so it is labelled like the rest.
//! - `MEROPE_MEMORY_EMBEDDING_URL`: not a switch but where meaning comes
//!   from, a model served on this machine instead of the site's
//!   (`memory::meaning::bench::served_here`). Labelled with its model name
//!   (`servedEmbedding`) so runs under different local embedding models are
//!   never taken up for one another, and also recorded beside the report
//!   (`embedding`).
//!
//! A run with none of the last four on labels nothing new: they are left
//! out of a label while off, so what an earlier run kept reads as before.
//! With any of them on, nothing kept by another run is taken up unless it
//! was written under the same (a background snapshot never is: it does not
//! say what it was written under).

use serde::Serialize;

use super::super::memory_nodes::context::NodeTurn;
use crate::services::agent::memory::meaning::bench as meaning;

/// Which layers are taken out of this run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ablation {
    pub(super) no_nodes: bool,
    pub(super) no_nightly: bool,
    pub(super) no_standing: bool,
    pub(super) no_evidence_gate: bool,
    #[serde(skip_serializing_if = "is_off")]
    pub(super) no_cues: bool,
    #[serde(skip_serializing_if = "is_off")]
    pub(super) meaning_only: bool,
    #[serde(skip_serializing_if = "is_off")]
    pub(super) fill_meaning: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) served_embedding: Option<String>,
}

/// A switch added after a label had a shape, left out of it while off.
fn is_off(on: &bool) -> bool {
    !*on
}

tokio::task_local! {
    /// What a test sets instead of the environment.
    static SET: Ablation;
}

/// This run's: as a test set it, else as the environment says.
pub(super) fn current() -> Ablation {
    SET.try_with(Clone::clone).unwrap_or_else(|_| Ablation {
        no_nodes: meaning::on("MEROPE_MEMORY_BENCH_NO_NODES"),
        no_nightly: meaning::on("MEROPE_MEMORY_BENCH_NO_NIGHTLY"),
        no_standing: meaning::on("MEROPE_MEMORY_BENCH_NO_STANDING"),
        no_evidence_gate: meaning::on("MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE"),
        no_cues: meaning::on("MEROPE_MEMORY_BENCH_NO_CUES"),
        meaning_only: meaning::meaning_only(),
        fill_meaning: meaning::fill_meaning(),
        served_embedding: meaning::served_here().map(|(_, name)| name),
    })
}

/// The name of the model served on this machine that meaning came from,
/// for the report: only its name, never where it was reached.
pub(super) fn served_embedding_name() -> Option<String> {
    current().served_embedding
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
    pub(super) fn any(&self) -> bool {
        *self != Self::default()
    }

    /// What a report says of it: nothing when no layer is taken out, so a
    /// run without one reports as it always did.
    pub(super) fn label(&self) -> Option<serde_json::Value> {
        self.any().then(|| serde_json::json!(self))
    }

    /// What a report says beside the ablation, so its numbers are read
    /// for what they are: nothing when none of this applies.
    pub(super) fn notes(&self) -> Vec<&'static str> {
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
        if self.no_cues {
            notes.push(
                "noCues leaves out thinking what to look for: recall had the message alone, and \
                 gated is wide",
            );
        }
        if self.meaning_only {
            notes.push(
                "meaningOnly lets the embedding model alone pick, by cosine, among memories each \
                 given its vector first; any memory or query left without a vector is recorded as \
                 a failed call",
            );
        }
        if self.fill_meaning {
            notes.push(
                "fillMeaning takes nothing out: every memory recall went through had its vector \
                 first, as the site gives them behind its replies over time",
            );
        }
        if self.served_embedding.is_some() {
            notes.push(
                "servedEmbedding: meaning came from a model served on this machine (named in \
                 servedEmbedding and embedding), not the site's embedding model",
            );
        }
        notes
    }

    /// Writing kept by another run, `under` the ablation its row says (none
    /// when every layer was in), taken up by this one: only under the same.
    /// What was kept already has, or lacks, what a layer writes, whatever
    /// this run takes out, so it would be scored as one ablation and
    /// labelled another.
    pub(super) fn takes_up(&self, under: Option<&serde_json::Value>, what: &str) {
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
    pub(super) fn takes_up_background(&self, kept: Option<&str>, resume: Option<&str>) {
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
    pub(super) fn notes_line_by_line(&self) {
        assert!(
            !self.no_evidence_gate,
            "the evidence gate is taken out only in going over a private talk: run \
             MEROPE_MEMORY_BENCH_NO_EVIDENCE_GATE=1 with MEROPE_MEMORY_BENCH_WAY=settle"
        );
    }

    /// Her nodes as read for an answer, without how their life stands when
    /// it is taken out: off every node's head, and what was kept beside it.
    pub(super) fn read(&self, mut nodes: NodeTurn) -> NodeTurn {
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

/// Each layer taken out on its own, the evidence gate too, and each other
/// switch on its own.
pub(super) fn each_alone() -> [Ablation; 8] {
    [
        Ablation {
            no_nodes: true,
            ..Default::default()
        },
        Ablation {
            no_nightly: true,
            ..Default::default()
        },
        Ablation {
            no_standing: true,
            ..Default::default()
        },
        Ablation {
            no_evidence_gate: true,
            ..Default::default()
        },
        Ablation {
            no_cues: true,
            ..Default::default()
        },
        Ablation {
            meaning_only: true,
            ..Default::default()
        },
        Ablation {
            fill_meaning: true,
            ..Default::default()
        },
        Ablation {
            served_embedding: Some("served-here".to_string()),
            ..Default::default()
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

/// Runs `plain` (no cues) and `cued`, skipping both under `wide_only` and
/// reusing `plain` for `cued` under `no_cues` so the model is never paid twice
/// for the same recall.
pub(super) async fn plain_and_cued<T: Clone, FP, FutP, FC, FutC>(
    wide_only: bool,
    no_cues: bool,
    ask_plain: FP,
    ask_cued: FC,
) -> (Option<T>, Option<T>)
where
    FP: FnOnce() -> FutP,
    FutP: std::future::Future<Output = T>,
    FC: FnOnce() -> FutC,
    FutC: std::future::Future<Output = T>,
{
    if wide_only {
        return (None, None);
    }
    let plain = ask_plain().await;
    let cued = if no_cues {
        plain.clone()
    } else {
        ask_cued().await
    };
    (Some(plain), Some(cued))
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
        assert_eq!(with(standing.clone(), async { current() }).await, standing);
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
        assert!(with(gate.clone(), async { without_evidence_gate() }).await);
        assert!(!with(standing, async { without_evidence_gate() }).await);
        assert_eq!(gate.label().unwrap()["noEvidenceGate"], true);
    }

    /// A switch added later is in a label only while on: a label written
    /// before it was there reads the same, and one with it on reads apart.
    #[test]
    fn a_later_switch_is_in_a_label_only_while_on() {
        let written_before = serde_json::json!({
            "noNodes": false, "noNightly": false, "noStanding": true, "noEvidenceGate": false
        });
        let standing = Ablation {
            no_standing: true,
            ..Default::default()
        };
        standing.takes_up(Some(&written_before), "an answer");
        let later = [
            ("noCues", serde_json::json!(true)),
            ("meaningOnly", serde_json::json!(true)),
            ("fillMeaning", serde_json::json!(true)),
            ("servedEmbedding", serde_json::json!("served-here")),
        ];
        let all = each_alone();
        for (set, (name, expected)) in all[4..].iter().zip(later) {
            let label = set.label().unwrap();
            assert_eq!(label[name], expected, "{set:?}");
            assert_eq!(label.as_object().unwrap().len(), 5, "{label}");
            assert_eq!(set.notes().len(), 1, "{set:?}");
            let taken = std::panic::catch_unwind(|| set.takes_up(Some(&written_before), "x"));
            assert!(taken.is_err(), "{set:?}");
            assert!(std::panic::catch_unwind(|| set.takes_up(None, "x")).is_err());
        }
        // Two different local embedding model names never take up each other's rows.
        let model_a = Ablation {
            served_embedding: Some("embed-a".to_string()),
            ..Default::default()
        };
        let model_b = Ablation {
            served_embedding: Some("embed-b".to_string()),
            ..Default::default()
        };
        let label_a = model_a.label().unwrap();
        model_a.takes_up(Some(&label_a), "same local embedding");
        assert!(std::panic::catch_unwind(|| model_b.takes_up(Some(&label_a), "other local embedding")).is_err());
        let both = Ablation {
            no_cues: true,
            meaning_only: true,
            ..Default::default()
        };
        assert_eq!(both.label().unwrap().as_object().unwrap().len(), 6);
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

    #[tokio::test]
    async fn no_cues_reuses_plain_without_asking_a_second_time() {
        let mut plain_calls = 0usize;
        let mut cued_calls = 0usize;
        let (plain, cued) = plain_and_cued(
            false,
            true,
            || {
                plain_calls += 1;
                async { "plain" }
            },
            || {
                cued_calls += 1;
                async { "cued" }
            },
        )
        .await;
        assert_eq!(plain_calls, 1);
        assert_eq!(cued_calls, 0);
        assert_eq!(plain, Some("plain"));
        assert_eq!(cued, Some("plain"));

        let mut wide_plain_calls = 0usize;
        let mut wide_cued_calls = 0usize;
        let (w_plain, w_cued) = plain_and_cued(
            true,
            false,
            || {
                wide_plain_calls += 1;
                async { "never" }
            },
            || {
                wide_cued_calls += 1;
                async { "never" }
            },
        )
        .await;
        assert_eq!(wide_plain_calls, 0);
        assert_eq!(wide_cued_calls, 0);
        assert!(w_plain.is_none() && w_cued.is_none());
    }
}
