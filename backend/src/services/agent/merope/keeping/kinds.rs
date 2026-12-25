//! What a step wants, by name: said in counts and in the log, and so of
//! nothing anyone said.

use myriad_memory::keep::pass::{What, Write};
use myriad_memory::keep::step::{Note, Want};

pub(super) fn of(want: &Want) -> &'static str {
    match want {
        Want::Ask(ask) => ask.operation,
        Want::Wait { .. } => "wait",
        Want::TimeLeft => "timeLeft",
        Want::StartDeadline { .. } => "startDeadline",
        Want::LeftUntil { .. } => "leftUntil",
        Want::Read(what) => read(what),
        Want::Write(what) => write(what),
        Want::HoldMind => "holdMind",
        Want::LetGoMind => "letGoMind",
        Want::Note { what } => note(what),
    }
}

fn read(what: &What) -> &'static str {
    match what {
        What::LinesBefore { .. } => "linesBefore",
        What::LinesFrom { .. } => "linesFrom",
        What::SiteOwner => "siteOwner",
        What::KeptUnder { .. } => "keptUnder",
        What::OnNodes { .. } => "onNodes",
        What::Landing { .. } => "landing",
        What::Now => "now",
        What::HerClock { .. } => "herClock",
        What::AskedNotToKeep => "askedNotToKeep",
        What::AwaitingSecondLook { .. } => "awaitingSecondLook",
        What::AboutThem => "aboutThem",
        What::BroughtToMind { .. } => "broughtToMind",
        What::Nodes { .. } => "nodes",
        What::SaidOfHerself { .. } => "saidOfHerself",
        What::KeptAboutThem => "keptAboutThem",
        What::PlaceOf { .. } => "placeOf",
        What::PlaceBefore { .. } => "placeBefore",
        What::FoldedNode { .. } => "foldedNode",
        What::FoldedNodes { .. } => "foldedNodes",
        What::Heads { .. } => "heads",
        What::StandingOn { .. } => "standingOn",
        What::StillHeld { .. } => "stillHeld",
        What::LearnedOn { .. } => "learnedOn",
        What::RemindedOf { .. } => "remindedOf",
        What::TheirName => "theirName",
        What::NewTopicKey => "newTopicKey",
        What::SyncNow => "syncNow",
    }
}

fn write(what: &Write) -> &'static str {
    match what {
        Write::OnNodes { .. } => "writeOnNodes",
        Write::PlaceLater { .. } => "writePlaceLater",
        Write::PutOnNodes { .. } => "writePutOnNodes",
        Write::TakenBack { .. } => "writeTakenBack",
        Write::BuiltEmpty { .. } => "writeBuiltEmpty",
        Write::StandingStarted { .. } => "writeStandingStarted",
        Write::StandingSeen { .. } => "writeStandingSeen",
    }
}

fn note(what: &Note) -> &'static str {
    match what {
        Note::Judged => "judged",
        Note::AskedAgain { .. } => "toldAskedAgain",
        Note::LeftOut { .. } => "toldLeftOut",
        Note::NotJudged { .. } => "toldNotJudged",
        Note::Counted(_) => "toldCounted",
        Note::NotPlaced { .. } => "toldNotPlaced",
        Note::Nodes(_) => "toldOfNodes",
    }
}
