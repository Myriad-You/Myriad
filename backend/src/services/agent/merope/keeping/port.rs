//! The port itself: how a request is made, by kind, and which lane of a
//! going over makes it.

use std::pin::Pin;
use std::time::{Duration, Instant};

use futures::FutureExt;
use futures::future::BoxFuture;
use myriad_memory::keep::{pass::Read, step::Got};
use sea_orm::DatabaseConnection;
use serde_json::Value;
use tokio::task::futures::TaskLocalFuture;
use tokio::time::error::Elapsed;

use super::tape;
use crate::services::agent::merope::{call, clock};
use crate::services::her_log::pen::{self, Thought};

/// Something read from the database or written to it: one read, or one
/// write in a transaction of its own.
pub(in crate::services::agent::merope) trait Want: Send {
    type Got;

    /// Done as the request says.
    fn met(self, db: &DatabaseConnection) -> impl Future<Output = Self::Got> + Send;

    /// On no tape itself, but what it asks for in turn.
    const THROUGH: bool = false;

    /// On a tape, as the core wants it, and of whom; none where no step of
    /// its asks for it.
    fn wanted(&self) -> Option<tape::Wanted> {
        None
    }

    /// What was got, as the core reads it.
    fn as_read(_got: &Self::Got) -> Option<Read> {
        None
    }

    /// [`Self::as_read`], or what was written, as the core is told it.
    fn as_got(got: &Self::Got) -> Option<Got> {
        Self::as_read(got).map(Got::Read)
    }
}

/// `want`, read or written now. Boxed: what is read is laid out here, not in
/// every caller's future.
pub(in crate::services::agent::merope) fn want<'a, W: Want + 'a>(
    db: &'a DatabaseConnection,
    want: W,
) -> BoxFuture<'a, W::Got> {
    let nth = if W::THROUGH {
        None
    } else {
        tape::wanted(&want)
    };
    let met = want.met(db);
    let met = met.inspect(move |got| tape::came::<W>(nth, got));
    Box::pin(met)
}

/// Something the site has at hand, with nothing to wait for.
pub(in crate::services::agent::merope) trait AtOnce {
    type Got;

    /// Put on a tape by itself, with what it is of.
    const TAPED: bool = false;

    fn met(self) -> Self::Got;
}

/// `want`, as it is this moment.
pub(in crate::services::agent::merope) fn at_once<W: AtOnce>(want: W) -> W::Got {
    if !W::TAPED {
        tape::other();
    }
    want.met()
}

/// What time it is.
pub(crate) struct Clock;

impl AtOnce for Clock {
    type Got = chrono::DateTime<chrono::Utc>;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        let now = clock::now();
        tape::clock(now);
        now
    }
}

/// The zone her day runs in.
pub(crate) struct Zone;

impl AtOnce for Zone {
    type Got = clock::Zone;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        let zone = clock::zone();
        tape::zone(zone);
        zone
    }
}

/// This moment, for how long is left. In a test that really waits
/// ([`really_waiting`]), by the clock it waits on.
fn this_moment() -> Instant {
    #[cfg(test)]
    if WAITS.get() {
        return tokio::time::Instant::now().into_std();
    }
    Instant::now()
}

/// From this moment, `after` more: until when.
pub(crate) struct StartDeadline {
    pub after: Duration,
}

impl AtOnce for StartDeadline {
    type Got = Instant;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        let until = this_moment() + self.after;
        tape::started(self.after, until);
        until
    }
}

/// How long is left until `until`; none once it is past.
pub(crate) struct TimeLeft {
    pub until: Instant,
}

impl AtOnce for TimeLeft {
    type Got = Duration;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        let left = self.until.saturating_duration_since(this_moment());
        tape::time_left(self.until, left);
        left
    }
}

/// Her mind held here, until what is given back is dropped; none while it is
/// on another device.
pub(crate) struct HoldMind;

impl AtOnce for HoldMind {
    type Got = Option<Thought>;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        let held = pen::think();
        tape::mind(held.is_some());
        held
    }
}

/// The key of a topic begun again under a forgotten one's name.
pub(crate) struct NewTopicKey;

impl AtOnce for NewTopicKey {
    type Got = String;

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        #[cfg(test)]
        if let Some(key) = crate::services::channel_group::g0_pins::topic_key() {
            tape::topic_key(&key);
            return key;
        }
        let key = format!(
            "minted:t{}",
            &uuid::Uuid::new_v4().simple().to_string()[..24]
        );
        tape::topic_key(&key);
        key
    }
}

/// Told only: the answer to `how` read as one ([`call::Ask::judged`]).
pub(crate) struct Judged {
    pub how: call::Ask,
}

impl AtOnce for Judged {
    type Got = ();

    const TAPED: bool = true;

    fn met(self) -> Self::Got {
        tape::judged(&self.how);
        self.how.judged();
    }
}

/// A model asked once, for JSON: how (its voice, who it is billed to, its
/// cache, its limits), and with what words.
pub(crate) struct Ask<'a> {
    pub how: call::Ask,
    pub system: &'a str,
    pub input: &'a str,
    pub schema_name: &'a str,
    pub schema: &'a Value,
}

/// `want`'s answer as it came, or the kind of failure.
pub(in crate::services::agent::merope) fn ask<'a>(
    want: Ask<'a>,
) -> impl Future<Output = Result<String, call::Failure>> {
    #[cfg(test)]
    let on = (want.how.operation(), lane());
    #[cfg(test)]
    ASKED_ON.with_borrow_mut(|asked| asked.push(on));
    let nth = tape::asked(&want);
    let asked = want
        .how
        .json_raw(want.system, want.input, want.schema_name, want.schema);
    asked.inspect(move |answer| {
        #[cfg(test)]
        ANSWERED_ON.with_borrow_mut(|answered| answered.push(on));
        tape::answered(nth, answer);
    })
}

/// `asked`, let go of after `within`, whatever it is doing.
pub(in crate::services::agent::merope) fn cut_after<F: Future>(
    within: Duration,
    asked: F,
) -> impl Future<Output = Result<F::Output, Elapsed>> {
    let asked = tape::cut_after(within, asked);
    tokio::time::timeout(within, asked)
}

/// `work`, let go of after `within`, whatever of it is being done.
pub(in crate::services::agent::merope) fn all_within<F: Future>(
    within: Duration,
    work: F,
) -> impl Future<Output = Result<F::Output, Elapsed>> {
    let work = tape::limited(within, work);
    tokio::time::timeout(sooner(within), work).inspect(|came| {
        if came.is_err() {
            tape::cut_off();
        }
    })
}

/// So long, before what comes next.
pub(crate) struct Wait {
    pub long: Duration,
}

pub(in crate::services::agent::merope) async fn wait(want: Wait) {
    let nth = tape::waiting(want.long);
    tokio::time::sleep(want.long).await;
    tape::waited(nth);
}

#[cfg(test)]
thread_local! {
    static WAITS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    static SOONER: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    static THINKING: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What has so long, or till sooner where a test says so.
#[cfg(test)]
pub(super) fn sooner(within: Duration) -> Duration {
    SOONER.get().map_or(within, |sooner| sooner.min(within))
}

/// What has so long.
#[cfg(not(test))]
pub(super) const fn sooner(within: Duration) -> Duration {
    within
}

/// What is let go of when its time is up ([`all_within`]) is after `within`,
/// on this thread, till this is dropped: asked for as long as ever.
#[cfg(test)]
pub(in crate::services::agent::merope) struct Sooner(());

#[cfg(test)]
pub(in crate::services::agent::merope) fn let_go_after(within: Duration) -> Sooner {
    SOONER.set(Some(within));
    Sooner(())
}

#[cfg(test)]
impl Drop for Sooner {
    fn drop(&mut self) {
        SOONER.set(None);
    }
}

/// How often her mind is held as something is put off till later.
#[cfg(test)]
pub(super) fn put_off() {
    THINKING.with_borrow_mut(|held| held.push(pen::thinking()));
}

/// How often her mind was held each time something was put off on this
/// thread, since this was last called.
#[cfg(test)]
pub(in crate::services::agent::merope) fn held_as_put_off() -> Vec<usize> {
    THINKING.take()
}

/// What is not waited for in tests is, on this thread, till this is
/// dropped; and how long is left is seen by the clock it waits on, tokio's,
/// which a test may have paused.
#[cfg(test)]
pub(in crate::services::agent::merope) struct ReallyWaiting(());

#[cfg(test)]
pub(in crate::services::agent::merope) fn really_waiting() -> ReallyWaiting {
    WAITS.set(true);
    ReallyWaiting(())
}

#[cfg(test)]
impl Drop for ReallyWaiting {
    fn drop(&mut self) {
        WAITS.set(false);
    }
}

/// Whether a test waits so long between one try and the next. When not, it
/// is as though it had.
#[cfg(test)]
pub(in crate::services::agent::merope) fn waits(long: Duration) -> bool {
    if !WAITS.get() {
        tape::waited(tape::waiting(long));
    }
    WAITS.get()
}

/// It always waits: only a test goes on as though it had.
#[cfg(not(test))]
pub(in crate::services::agent::merope) const fn waits(_long: Duration) -> bool {
    true
}

/// Where in a going over a request is made: what runs side by side asks on
/// lanes of its own, each in an order of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Lane {
    /// Going over the stretch, up to what is to be committed.
    Pass,
    /// In it, whether what it doubts was taken back.
    Doubts,
    /// Beside that, what is asked again of the lines left out.
    Again,
    /// After it is committed, a group's too: put on her nodes, and how things
    /// stand.
    Nodes,
}

tokio::task_local! {
    static LANE: Lane;
}

/// `work`, its requests made on `lane`. Seen by what `work` calls and by
/// nothing else, whatever runs beside it in the same task; what others call
/// too (her upkeep, a group's talk read) asks on none there.
pub(in crate::services::agent::merope) fn in_lane<F: Future>(
    lane: Lane,
    work: F,
) -> TaskLocalFuture<Lane, Pin<Box<F>>> {
    LANE.scope(lane, Box::pin(work))
}

/// The lane a request made now is on.
pub(in crate::services::agent::merope) fn lane() -> Option<Lane> {
    LANE.try_with(|lane| *lane).ok()
}

#[cfg(test)]
thread_local! {
    static ASKED_ON: std::cell::RefCell<Vec<(&'static str, Option<Lane>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static ANSWERED_ON: std::cell::RefCell<Vec<(&'static str, Option<Lane>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// What a model was asked by [`ask`] on this thread since this was last
/// called, in order: its operation, and the lane it was asked on.
#[cfg(test)]
pub(in crate::services::agent::merope) fn asked_on() -> Vec<(&'static str, Option<Lane>)> {
    ASKED_ON.take()
}

/// [`asked_on`], as each was answered: one let go of before it was is not
/// among them.
#[cfg(test)]
pub(in crate::services::agent::merope) fn answered_on() -> Vec<(&'static str, Option<Lane>)> {
    ANSWERED_ON.take()
}
