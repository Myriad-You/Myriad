//! How much there is on a tape: about as many bytes as it is written out
//! in, counted and never written.

use std::io::{self, Write};

use serde::Serialize;

use super::tape::{Kept, Wanted};

/// Of each thing on it beside what it says.
const EACH: usize = 128;

struct Counted(usize);

impl Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn of<T: Serialize>(said: &T) -> usize {
    let mut counted = Counted(0);
    // Counting never fails; what cannot be written out is told as it is
    // held to.
    let _ = serde_json::to_writer(&mut counted, said);
    counted.0
}

pub(super) fn of_got(got: &myriad_memory::keep::step::Got) -> usize {
    of(got)
}

pub(super) fn of_kept(kept: &Kept) -> usize {
    let wanted = match &kept.wanted {
        Wanted::Ask {
            how, system, input, ..
        } => of(how) + system.len() + input.len(),
        Wanted::Read { what, .. } => of(what),
        Wanted::Write { what, .. } => of(what),
        Wanted::NotPlaced(why) => of(why),
        Wanted::Told(told) => of(told),
        Wanted::Wait { .. }
        | Wanted::TimeLeft { .. }
        | Wanted::StartDeadline { .. }
        | Wanted::Clock
        | Wanted::Zone(_)
        | Wanted::HoldMind
        | Wanted::LetGoMind
        | Wanted::Limit { .. }
        | Wanted::CutOff
        | Wanted::Judged { .. }
        | Wanted::Other => 0,
    };
    EACH + wanted + kept.got.as_ref().map_or(0, of_got)
}
