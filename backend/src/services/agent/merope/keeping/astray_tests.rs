//! The core's steps going astray, or breaking, where a test says so.

use std::cell::Cell;

use super::host::Astray;

thread_local! {
    static FITS: Cell<Option<usize>> = const { Cell::new(None) };
    static BREAKS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Whether there are any more till `left` is up; as many as there are, when
/// nothing is said.
fn more(left: &'static std::thread::LocalKey<Cell<Option<usize>>>) -> bool {
    let Some(more) = left.get() else {
        return true;
    };
    left.set(Some(more.saturating_sub(1)));
    more > 0
}

pub(super) fn fits() -> Result<(), Astray> {
    if more(&FITS) {
        Ok(())
    } else {
        Err(Astray("a test has it so"))
    }
}

/// A step breaks, on something that was said.
pub(super) fn breaks() {
    assert!(more(&BREAKS), "我家的猫今天满三岁了");
}

/// What is gone over by the core's steps on this thread goes astray once so
/// many of them did not, and every time from then on, till this is dropped.
#[must_use]
pub(in crate::services::agent::merope) struct GoesAstray(());

pub(in crate::services::agent::merope) fn goes_astray_after(steps: usize) -> GoesAstray {
    FITS.set(Some(steps));
    GoesAstray(())
}

/// So too, a step after it began breaking.
pub(in crate::services::agent::merope) fn breaks_after(steps: usize) -> GoesAstray {
    BREAKS.set(Some(steps));
    GoesAstray(())
}

impl Drop for GoesAstray {
    fn drop(&mut self) {
        FITS.set(None);
        BREAKS.set(None);
    }
}
