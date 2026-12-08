//! One link, from the upgrade to the close: the handshake, what the child
//! sends, the runs it follows, her mood, and the heartbeat that also checks
//! the device is still one.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::extract::ws::{CloseFrame, WebSocket};
use futures::StreamExt;
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::services::agent::merope::{self, MoodTransition};
use crate::services::agent::notifications::{NotificationEvent, get_notification_manager};
use crate::services::agent::run::{
    ProcessContext, ProcessRequest, agent_run_envelopes, agent_run_event_is_terminal,
    start_for_user,
};
use crate::services::agent::run_hub::{AgentRun, get_live_run_for_user, get_run_for_user};
use crate::services::agent::{AgentInteractionMode, AgentProgressEvent};
use crate::services::persona_sync::devices::{self, Device, Refused};

use super::contract::{CONTRACT, Close, Timing, valid_id};
use super::ended::Ended;
use super::held_up::{frame_type, held_up};
use super::reading::{self, At, Came, Wire};
use super::turns::{self, Turn};

/// Frames a run follower or the mood follower may have waiting.
const QUEUED_FRAMES: usize = 256;

/// Capabilities of the contract the site does not take yet: a child that
/// lists them is not told they were accepted, so it never sends their
/// frames to a host that would not read them (glance: core #116, made on
/// the site later).
pub(super) const NOT_YET: [&str; 1] = ["glance"];

/// How soon after the ack a child's `link.dropped` still points at the
/// reliable frame acked last of its type (a child tells it at once).
const UNREAD_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);
/// A child kept current (`conversations.live`) is told of a change to her
/// conversations as the database announces it (D45); this slow check is only
/// behind it, for an announcement missed.
const CONVERSATIONS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(test)]
thread_local! {
    /// A test's own slow check, for the links served on its thread.
    pub(super) static CONVERSATIONS_EVERY_IN_TEST: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

/// The account has its partner id: her nodes in the site owner's talk go
/// under it, off the welcome's way.
fn talk_under_partner(db: DatabaseConnection) {
    tokio::spawn(async move {
        if let Err(error) = crate::services::agent::merope::memory_nodes::partner::settle(&db).await
        {
            tracing::warn!(%error, "[link] the site owner's talk could not move to the partner id");
        }
    });
}

/// A sync frame's type as a log may name it: one of the sync family's, else
/// `?` (never other text a side sent).
fn sync_t(frame: &Value) -> &str {
    frame["t"]
        .as_str()
        .filter(|t| myriad_her_link::needs_sync(t))
        .unwrap_or("?")
}

fn conversations_every() -> std::time::Duration {
    #[cfg(test)]
    if let Some(every) = CONVERSATIONS_EVERY_IN_TEST.with(std::cell::Cell::get) {
        return every;
    }
    CONVERSATIONS_EVERY
}

/// A frame on its way to the child; the link numbers it as it goes out.
#[derive(Clone)]
pub(super) struct Outgoing {
    pub(super) t: &'static str,
    pub(super) id: Option<String>,
    pub(super) body: Value,
}

pub(super) fn frame(t: &'static str, body: Value) -> Outgoing {
    Outgoing { t, id: None, body }
}

impl Outgoing {
    /// A frame that is not kept: an answer, or a latest value.
    pub(super) fn latest(t: &'static str, body: Value) -> Self {
        frame(t, body)
    }

    /// A reliable frame: kept until acked, by its id.
    pub(super) fn reliable(t: &'static str, id: String, body: Value) -> Self {
        Self {
            t,
            id: Some(id),
            body,
        }
    }
}

/// A frame as a child sends it. Every field but `id` is required.
#[derive(Deserialize)]
pub(super) struct Inbound {
    /// The frame version; `None` from an end that sends none (protocol 1).
    #[serde(default)]
    pub(super) v: Option<u64>,
    pub(super) t: String,
    pub(super) seq: u64,
    pub(super) ack: u64,
    #[serde(default)]
    pub(super) id: Option<String>,
    #[allow(dead_code)]
    at: i64,
    pub(super) body: Value,
}

/// `custom_data` with `images` as the site's chat attaches them
/// (`customData.attachments[].image`), for `chat_attachments::take_images` to
/// take out, check and hand her for this turn only; at most the contract's
/// `input.maxItems.images`, the rest left out.
pub(super) fn with_images(custom_data: Option<Value>, images: Vec<String>) -> Option<Value> {
    if images.is_empty() {
        return custom_data;
    }
    let mut data = match custom_data {
        Some(Value::Object(data)) => data,
        _ => serde_json::Map::new(),
    };
    let attachments = images
        .into_iter()
        .take(
            CONTRACT.frames["input"]
                .max_items
                .get("images")
                .copied()
                .unwrap_or(0),
        )
        .map(|image| json!({ "image": image }))
        .collect();
    data.insert("attachments".into(), Value::Array(attachments));
    Some(Value::Object(data))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Hello {
    pub(super) protocol: u32,
    pub(super) role: String,
    pub(super) surface: String,
    #[serde(default)]
    pub(super) capabilities: Vec<String>,
    /// The epoch the end last heard; a host must hold the lease at it.
    #[serde(default)]
    pub(super) host_epoch: Option<i64>,
    /// `{name, version}` of the app there: read only for what shows which
    /// ends are linked (`alive`), whatever its shape; never acted on.
    #[serde(default)]
    pub(super) app: Option<Value>,
}

/// What `host.freeze` tells the device she lives on: the move she is frozen
/// for there, and what it is (a move back to the site, or a reclaim from a
/// backup by another device).
pub(super) fn freeze_body(moving: &crate::services::persona_sync::lease::Move) -> Value {
    json!({
        "moveId": moving.id,
        "kind": moving.kind,
        "to": moving.to,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Input {
    pub(super) surface: String,
    pub(super) text: String,
    #[serde(default)]
    pub(super) session_id: Option<String>,
    #[serde(default)]
    pub(super) rig_state: Option<Value>,
    /// What the owner showed her with it (`images` capability): data URLs.
    #[serde(default)]
    pub(super) images: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Resume {
    pub(super) turn_id: String,
    pub(super) after_seq: u64,
    #[serde(default)]
    pub(super) run_id: Option<String>,
}

/// Serves her link to `device` until either end closes it.
pub(crate) async fn serve(socket: WebSocket, db: DatabaseConnection, device: Device) {
    serve_with(socket, db, device, Timing::from_contract()).await;
}

pub(super) async fn serve_with(
    socket: WebSocket,
    db: DatabaseConnection,
    device: Device,
    timing: Timing,
) -> Ended {
    let (registered, closed) = super::open(&device.id, device.user_id);
    let (sink, stream) = socket.split();
    let wire = Wire::new(sink, &device.id, registered);
    let (frames, _reading) = reading::read(stream, wire.clone(), timing.heartbeat);
    let (tx, rx) = mpsc::channel(QUEUED_FRAMES);
    let mut link = Link {
        db,
        owner: device.user_id,
        device,
        linked_at: crate::clock::now().timestamp_millis(),
        timing,
        tx,
        queue: Vec::new(),
        vectors: super::vectors::Said::default(),
        wire: wire.clone(),
        heard: 0,
        hello: false,
        follows: HashMap::new(),
        moods: None,
        registered,
        takes_say: false,
        playback: false,
        touch: false,
        worn: None,
        directions: HashMap::new(),
        taken: HashSet::new(),
        unacked: Vec::new(),
        said: HashSet::new(),
        sent_as: HashMap::new(),
        last_acked: HashMap::new(),
        senses: Default::default(),
        experience: false,
        moments: false,
        streams: false,
        now_sessions: false,
        now_sessions2: false,
        now_choices: false,
        cards: false,
        images: false,
        deputy: false,
        versions: None,
        nodes: false,
        proposals: None,
        acts: false,
        calls: false,
        wardrobe: None,
        readings: None,
        live: None,
        host: false,
        sync: false,
        relay: None,
        keeps_log: false,
        lends: None,
        core_refused: HashSet::new(),
        let_go: false,
    };
    tracing::info!(device = %link.device.id, "[link] opened");
    let ended = link.run(frames, rx, closed).await;
    let why = ended.here();
    // Closed for speaking another protocol: its devices page says the app on
    // it is to be updated, until a hello of it is taken.
    if why == Some(Close::UnsupportedProtocol)
        && let Err(error) = devices::app_outdated(&link.db, &link.device.id, true).await
    {
        tracing::warn!(%error, device = %link.device.id, "[link] that the app is to be updated could not be kept");
    }
    // A device that is not one any more fails what it was asked to do.
    if matches!(why, Some(Close::Revoked | Close::OwnerChanged)) {
        super::act::forget_device(&link.device.id);
    }
    // A newer link of the device keeps the presence it reports.
    link.finish(why != Some(Close::Replaced));
    super::forget(&link.device.id, registered);
    tracing::info!(
        device = %link.device.id,
        why = ended.why(),
        code = %ended.code(),
        reason = ?ended.reason(),
        "[link] closed"
    );
    ended
}

struct Link {
    db: DatabaseConnection,
    owner: i32,
    device: Device,
    /// When this link opened, milliseconds since the epoch: what changed
    /// before it was held on the device while it was away.
    linked_at: i64,
    timing: Timing,
    /// For the run and mood followers.
    tx: mpsc::Sender<Outgoing>,
    /// What the frame just taken answers with, sent before anything else.
    queue: Vec<Outgoing>,
    /// What this link was told the site holds of her log.
    vectors: super::vectors::Said,
    /// The socket's way out.
    wire: Arc<Wire>,
    /// The highest seq of the child's taken up.
    heard: u64,
    hello: bool,
    /// The run each followed turn is being sent from.
    follows: HashMap<String, tokio::task::AbortHandle>,
    moods: Option<tokio::task::AbortHandle>,
    /// This link in the registry.
    registered: u64,
    /// It is not the device's link any more, and a frame of it was left
    /// unread for the next one: it ends, saying why it was let go.
    let_go: bool,
    /// The child said it takes `say`.
    takes_say: bool,
    /// The child said it takes `playback`: her director's refinements of
    /// what it is saying, and reports of how far it got.
    playback: bool,
    /// The child said it sends `touch`.
    touch: bool,
    /// The set this app wears, as last told, once the child said it takes
    /// `wardrobe` (`Some(None)`: none it can wear).
    worn: Option<Option<super::outfit::Worn>>,
    /// The playback direction each followed run is being sent from.
    directions: HashMap<String, tokio::task::AbortHandle>,
    /// Ids of the child's reliable body frames already taken on this
    /// connection (`speech.delivered`, `touch`).
    taken: HashSet<String>,
    /// Reliable frames sent on this connection and not yet acked: (seq, id).
    unacked: Vec<(u64, String)>,
    /// Reliable ids sent on this connection.
    said: HashSet<String>,
    /// The frame type each unacked reliable id went out as.
    sent_as: HashMap<String, &'static str>,
    /// Per reliable frame type, the last one the child's ack covered, and
    /// when. An ack says the child received and settled every frame up to
    /// it: took it, refused it, dropped it as one it cannot read (told only
    /// with `link.dropped`, where both listed `streams`) or passed it by; it
    /// says nothing of what came of one it took.
    last_acked: HashMap<&'static str, (String, std::time::Instant)>,
    /// What the child said it senses for her.
    senses: super::senses::Senses,
    /// The child said it sends `experience` (and asks `work.recall`).
    experience: bool,
    /// The child said it sends `moment`: what its senses saw for her.
    moments: bool,
    /// It listed streams: its stream.state and stream.event come up
    /// (`link.dropped` the one the host reads).
    streams: bool,
    /// The child said it tells the owner's coding-agent sessions as they
    /// change (`now.sessions`): `now.session` and `now.drop`.
    now_sessions: bool,
    /// Its welcome listed `now.sessions2`: a `now.session` may hold
    /// `ownerSaidAt`, `errors` and `overwrote`.
    now_sessions2: bool,
    /// Its welcome listed `now.choices`: a `now.session` that asks may
    /// hold the choices its question came with.
    now_choices: bool,
    /// It listed `cards` with `conversations.live`: its conversations show
    /// her cards, and the owner answers them there (`card.answer`).
    cards: bool,
    /// The child said it sends `images`: what the owner shows her, with their input.
    images: bool,
    /// It listed `deputy` (her temporary host): its `lease.epoch` carries
    /// the standing grant's `issued`, which another end's core refuses.
    deputy: bool,
    /// It listed `versions`: what its hello listed, for the site's reading
    /// of the versions it says (`link.versions`, `super::versions`).
    versions: Option<super::versions::Listed>,
    /// The child said it takes `nodes`: it is kept current with her nodes.
    nodes: bool,
    /// Her open proposals as the child was last told them, once it said it
    /// takes `proposals`.
    proposals: Option<Vec<(String, &'static str, i64)>>,
    /// The child said it takes `act`: the owner lets the site ask it to act.
    acts: bool,
    /// The child listed `calls`: it says what it can be asked to do
    /// (`call.offer`) and is told what it is granted (`super::calls`).
    calls: bool,
    /// Her wardrobe as the child was last told it, once it said it takes
    /// `wardrobe.list`.
    wardrobe: Option<Vec<Value>>,
    /// How names are read aloud, as the child was last told it (both listed
    /// `streams`).
    readings: Option<Vec<crate::services::agent::merope::readings::Reading>>,
    /// Her conversations as the child was last told them, once it said it
    /// takes `conversations.live`.
    live: Option<Live>,
    /// The end dialled in as her host (the device she lives on, H3e-7): it
    /// only hears what becomes of her there.
    host: bool,
    /// Whether this link's welcome said `sync` on: only then may the sync
    /// families (`lease`, `log`, `group`, `chat`) flow on it.
    sync: bool,
    /// While it syncs: what her log's relay remembers of this link session.
    relay: Option<crate::services::her_log::relay::Session>,
    /// The end keeps her log (`relay::keeps_log`): a side of it. One that
    /// keeps none is a child core to her log's relay, and takes only where
    /// her mind is of the sync families.
    keeps_log: bool,
    /// While it syncs: this link as her lends know it (`her_log::lend::open`).
    lends: Option<u64>,
    /// What the shared core refused of the child's frames on this link and
    /// was logged: `t code`, a frame type outside the contract as `?`.
    core_refused: HashSet<String>,
}

/// What a child kept current was last told of her conversations: the
/// change digest, and each conversation as sent.
#[derive(Default)]
struct Live {
    changes: String,
    told: HashMap<String, String>,
}

/// Why the link was let go, when it was: what waits behind is not worked
/// through then.
fn let_go(closed: &mut oneshot::Receiver<Close>) -> Option<Close> {
    use oneshot::error::TryRecvError;
    match closed.try_recv() {
        Ok(why) => Some(why),
        Err(TryRecvError::Closed) => Some(Close::Unavailable),
        Err(TryRecvError::Empty) => None,
    }
}

/// How a link ended that was let go before that was seen: as it was let go.
/// A newer link of the device keeps what it reports of itself then.
fn ended_unless_let_go(ended: Ended, closed: &mut oneshot::Receiver<Close>) -> Ended {
    let_go(closed).map_or(ended, Ended::Here)
}

impl Link {
    async fn run(
        &mut self,
        mut frames: mpsc::Receiver<Came>,
        mut rx: mpsc::Receiver<Outgoing>,
        mut closed: oneshot::Receiver<Close>,
    ) -> Ended {
        let hello_by = tokio::time::sleep(self.timing.hello);
        tokio::pin!(hello_by);
        let mut beat = tokio::time::interval_at(
            Instant::now() + self.timing.heartbeat,
            self.timing.heartbeat,
        );
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let every = conversations_every();
        let mut keep = tokio::time::interval_at(Instant::now() + every, every);
        keep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut changed = super::conversations::subscribe_changes();
        let mut nodes_changed = crate::services::agent::merope::nodes::subscribe();
        loop {
            let why = tokio::select! {
                why = &mut closed => {
                    // What was sent to it just before (her host told she moved).
                    while let Ok(outgoing) = rx.try_recv() {
                        self.queue.push(outgoing);
                    }
                    Some(why.unwrap_or(Close::Unavailable))
                }
                came = frames.recv() => match came {
                    Some(Came::Ended(ended)) => return ended_unless_let_go(ended, &mut closed),
                    None => return ended_unless_let_go(Ended::cut("the socket ended"), &mut closed),
                    Some(came) => match let_go(&mut closed) {
                        Some(why) => {
                            while let Ok(outgoing) = rx.try_recv() {
                                self.queue.push(outgoing);
                            }
                            Some(why)
                        }
                        None => self.work_through(came).await,
                    },
                },
                Some(outgoing) = rx.recv() => {
                    let mut waiting = vec![outgoing];
                    while waiting.len() < QUEUED_FRAMES
                        && let Ok(outgoing) = rx.try_recv()
                    {
                        waiting.push(outgoing);
                    }
                    self.queue.extend(self.vectors.worth_sending(waiting));
                    None
                }
                () = &mut hello_by, if !self.hello => Some(Close::Timeout),
                _ = beat.tick() => {
                    let began = Instant::now();
                    let _working = self.wire.working(At::Own("heartbeat"));
                    let why = self.beat().await;
                    if let Some(took_ms) = held_up(began) {
                        tracing::info!(device = %self.device.id, took_ms, "[link] the heartbeat held the link up");
                    }
                    why
                }
                _ = keep.tick(), if self.live.is_some() => {
                    self.conversations_step().await;
                    None
                }
                heard = changed.recv(), if self.live.is_some() => {
                    if self.changed_for_me(heard, &mut changed) {
                        self.conversations_step().await;
                    }
                    None
                }
                heard = nodes_changed.recv(), if self.nodes => {
                    if self.nodes_changed(heard, &mut nodes_changed) {
                        let _working = self.wire.working(At::Own("her nodes"));
                        self.tell_nodes().await;
                    }
                    None
                }
            };
            let why = if self.let_go {
                let why = (&mut closed).await.unwrap_or(Close::Unavailable);
                while let Ok(outgoing) = rx.try_recv() {
                    self.queue.push(outgoing);
                }
                Some(why)
            } else {
                why
            };
            self.wire.settled(self.heard);
            let queued = std::mem::take(&mut self.queue);
            for outgoing in queued {
                if !self.send(outgoing).await {
                    return match why {
                        Some(why) => Ended::Here(why),
                        None => self.unsent(&mut frames, &mut closed).await,
                    };
                }
            }
            if self.hello {
                self.wire.welcomed();
            }
            if let Some(why) = why {
                let began = Instant::now();
                self.wire
                    .close(CloseFrame {
                        code: why.code(),
                        reason: why.name().into(),
                    })
                    .await;
                self.sending_held_up("close", began);
                return Ended::Here(why);
            }
        }
    }

    /// The socket takes no more: what the child sent before is worked through
    /// all the same, in its order, with nothing said to it, until it is seen
    /// how the link ended; no further frame is begun past
    /// [`reading::LAST_FRAMES`].
    async fn unsent(
        &mut self,
        frames: &mut mpsc::Receiver<Came>,
        closed: &mut oneshot::Receiver<Close>,
    ) -> Ended {
        self.queue.clear();
        let by = Instant::now() + reading::LAST_FRAMES;
        loop {
            let most = by.min(Instant::now() + reading::LAST_WORDS);
            let came = match tokio::time::timeout_at(most, frames.recv()).await {
                Ok(Some(Came::Ended(ended))) => return ended_unless_let_go(ended, closed),
                Ok(Some(came)) => came,
                Ok(None) | Err(_) => {
                    return ended_unless_let_go(Ended::cut("a frame could not be sent"), closed);
                }
            };
            if let Some(why) = let_go(closed) {
                return Ended::Here(why);
            }
            if Instant::now() >= by {
                return Ended::cut("a frame could not be sent");
            }
            if let Some(why) = self.work_through(came).await {
                return Ended::Here(why);
            }
            if self.let_go {
                return Ended::Here(closed.await.unwrap_or(Close::Unavailable));
            }
            self.queue.clear();
        }
    }

    /// What came, worked through.
    async fn work_through(&mut self, came: Came) -> Option<Close> {
        match came {
            Came::Text { text, answered, .. } => {
                let began = Instant::now();
                let _working = self.wire.working(At::Frame(text.clone()));
                let why = self.take(text.as_str(), answered).await;
                let vector = self
                    .relay
                    .as_mut()
                    .and_then(crate::services::her_log::relay::Session::answered);
                if let Some(took_ms) = held_up(began) {
                    tracing::info!(
                        device = %self.device.id,
                        t = frame_type(text.as_str()),
                        took_ms,
                        held = vector.map(|vector| vector.held),
                        rows = vector.map(|vector| vector.rows),
                        batches = vector.map(|vector| vector.batches),
                        bodies = vector.map(|vector| vector.page.bodies),
                        holdings_ms = vector.map(|vector| vector.holdings_ms),
                        read_ms = vector.map(|vector| vector.page.read_ms),
                        bodies_ms = vector.map(|vector| vector.page.bodies_ms),
                        pack_ms = vector.map(|vector| vector.page.pack_ms),
                        "[link] a frame held the link up"
                    );
                }
                why
            }
            Came::Binary => {
                self.error("binary_unsupported", None);
                None
            }
            Came::Ended(_) => None,
        }
    }

    async fn send(&mut self, mut outgoing: Outgoing) -> bool {
        if outgoing.t == "lease.epoch"
            && !self.deputy
            && let Some(body) = outgoing.body.as_object_mut()
        {
            for field in crate::services::her_log::lease::DEPUTY_ONLY {
                body.remove(field);
            }
        }
        let Outgoing { t, id, body } = outgoing;
        self.vectors.sent(t, &body);
        let (unacked, said, sent_as) = (&mut self.unacked, &mut self.said, &mut self.sent_as);
        let kept = id.clone();
        let began = Instant::now();
        let sent = self
            .wire
            .send(t, id, body, |seq| {
                if let Some(id) = kept {
                    unacked.retain(|(_, sent)| *sent != id);
                    unacked.push((seq, id.clone()));
                    said.insert(id.clone());
                    sent_as.insert(id, t);
                }
            })
            .await;
        self.sending_held_up(t, began);
        sent
    }

    /// Logs a send the other side did not take for long: its socket is full.
    fn sending_held_up(&self, t: &str, began: Instant) {
        if let Some(took_ms) = held_up(began) {
            tracing::info!(device = %self.device.id, t, took_ms, "[link] sending a frame held the link up");
        }
    }

    /// Her conversations kept, as a step of the link's loop.
    async fn conversations_step(&mut self) {
        let began = Instant::now();
        let _working = self.wire.working(At::Own("her conversations"));
        self.keep_conversations().await;
        if let Some(took_ms) = held_up(began) {
            tracing::info!(device = %self.device.id, took_ms, "[link] her conversations held the link up");
        }
    }

    fn reply(&mut self, outgoing: Outgoing) {
        self.queue.push(outgoing);
    }

    /// How names are read aloud (`names.readings`), when it is not what the
    /// child was last told: a list too long for a frame is not sent, and
    /// what was last sent stands.
    async fn tell_readings(&mut self) {
        let Some(now) = super::name_readings::current(&self.db).await else {
            return;
        };
        if self.readings.as_ref() == Some(&now) {
            return;
        }
        // Too long, it is not tried again until the list changes.
        if let Some(frame) = super::name_readings::frame(&now) {
            self.reply(frame);
        }
        self.readings = Some(now);
    }

    /// A frame of her log, her lease or a lent chat while she syncs: what
    /// the server does with it is the relay's (`her_log::relay::take`).
    /// The link closes (`unavailable`) when a page of her log the device
    /// sent could not be settled: it names a page once, so on this link it
    /// would wait for ever; on the next, paging starts over.
    async fn relayed(&mut self, text: &str, seq: u64) -> Option<Close> {
        use crate::services::her_log::{self, relay};
        let Ok(frame) = serde_json::from_str::<Value>(text) else {
            tracing::info!(device = %self.device.id, t = "?", code = "bad_frame", "[link] a frame of her log was answered with an error");
            self.error("bad_frame", Some(seq));
            return None;
        };
        let settings = crate::services::her_log::current_settings();
        let session = self.relay.get_or_insert_with(relay::Session::default);
        let taken = relay::take(
            &self.db,
            her_log::keys::root(),
            &settings,
            self.owner,
            &self.device.id,
            // An end that keeps her log is the app on a computer; one that
            // keeps none is a child core, and holds no audience.
            if self.keeps_log {
                myriad_persona_log::Core::Pc
            } else {
                myriad_persona_log::Core::Child
            },
            session,
            &frame,
            crate::clock::now().timestamp_micros(),
        )
        .await;
        match taken {
            Ok(out) => self.deliver(out),
            Err(her_log::Error::Off) => {
                tracing::info!(device = %self.device.id, t = sync_t(&frame), code = "sync_off", "[link] a frame of her log was answered with an error");
                self.error("sync_off", Some(seq))
            }
            Err(her_log::Error::ClockAhead { .. }) => {
                tracing::info!(device = %self.device.id, t = sync_t(&frame), code = "clock_ahead", "[link] a frame of her log was answered with an error");
                self.error("clock_ahead", Some(seq))
            }
            Err(her_log::Error::Refused(why)) => {
                tracing::info!(device = %self.device.id, why = %why, "[link] a frame of her log was refused");
                self.error("bad_frame", Some(seq));
            }
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] a frame of her log was not taken");
                self.error("internal_error", Some(seq));
            }
        }
        self.relay
            .as_ref()
            .is_some_and(relay::Session::unsettled)
            .then_some(Close::Unavailable)
    }

    /// What the relay answers, each where it goes: back on this link, to
    /// one device, or to the owner's other computers too.
    fn deliver(&mut self, out: Vec<crate::services::her_log::relay::Outgoing>) {
        use crate::services::her_log::relay::To;
        for one in out {
            let outgoing = Outgoing {
                t: one.t,
                id: one.id,
                body: one.body,
            };
            match one.to {
                To::Sender => self.reply(outgoing),
                To::Device(device) if device == self.device.id => self.reply(outgoing),
                To::Device(device) => super::send_log(self.owner, &device, outgoing),
                To::Hosts => {
                    super::send_log_all(self.owner, &self.device.id, super::Reach::Sides, outgoing)
                }
                To::Everyone => {
                    super::send_log_all(
                        self.owner,
                        &self.device.id,
                        super::Reach::Everyone,
                        outgoing.clone(),
                    );
                    self.reply(outgoing);
                }
            }
        }
    }

    /// The end said what it runs: kept on its device with the site's
    /// reading, which it is told (`link.verdict`). One the shared core does
    /// not read is a bad frame.
    async fn versions_said(&mut self, text: &str, inbound: Inbound) {
        let read = serde_json::from_str::<Value>(text)
            .is_ok_and(|frame| super::contract::core_check(&frame).is_ok());
        let said = serde_json::from_value::<super::versions::Said>(inbound.body)
            .ok()
            .filter(|_| read);
        let (Some(said), Some(listed)) = (said, self.versions.as_ref()) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        let (usable, stopped) = super::versions::verdict(&said, listed);
        tracing::info!(
            device = %self.device.id,
            abi = said.core.abi,
            contract = said.contract,
            compared = super::versions::compared(&said),
            usable,
            ?stopped,
            "[link] an end said what it runs"
        );
        let kept = super::versions::kept(&said, usable, &stopped);
        if let Err(error) = devices::versions_said(&self.db, &self.device.id, kept).await {
            tracing::warn!(%error, device = %self.device.id, "[link] what the end runs could not be kept");
        }
        self.reply(Outgoing::latest(
            "link.verdict",
            super::versions::verdict_body(usable, &stopped),
        ));
    }

    fn error(&mut self, code: &str, frame_seq: Option<u64>) {
        let mut body = json!({ "code": code });
        if let Some(seq) = frame_seq {
            body["ref"] = seq.into();
        }
        self.reply(frame("error", body));
    }

    fn reject(&mut self, turn_id: &str, code: &str) {
        self.reply(frame(
            "run.rejected",
            json!({ "turnId": turn_id, "code": code }),
        ));
    }

    /// What the shared core's rules say of a frame from the child. The host
    /// answers it as before either way (see `contract::core_check`); the
    /// first refusal of each kind on a link is logged, so it shows whether a
    /// child sends one. Only the frame type and the code: the core's detail
    /// quotes what the child sent (an unknown type, a field name).
    fn core_reads(&mut self, text: &str) {
        let Ok(frame) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Err(refusal) = super::contract::core_check(&frame) else {
            return;
        };
        let t = frame["t"]
            .as_str()
            .filter(|t| CONTRACT.frames.contains_key(*t))
            .unwrap_or("?");
        if self.core_refused.insert(format!("{t} {}", refusal.code)) {
            tracing::info!(device = %self.device.id, t, code = %refusal.code, "[link] the shared core refuses a frame from the child");
        }
    }

    /// A text frame of the child's; `answered`, a ping already answered as it
    /// was read. `Some` closes the link.
    async fn take(&mut self, text: &str, answered: bool) -> Option<Close> {
        self.core_reads(text);
        let Ok(inbound) = serde_json::from_str::<Inbound>(text) else {
            if !self.hello {
                return Some(Close::BadFrame);
            }
            self.error("bad_frame", None);
            return None;
        };
        #[cfg(test)]
        reading::held::wait(&self.device.id, &inbound.t).await;
        let heard = self.heard;
        self.heard = heard.max(inbound.seq);
        let kept = self.acked(inbound.ack);
        if !kept.is_empty() {
            crate::services::her_log::lend::keep(
                &self.db,
                &crate::services::her_log::lend::Platforms,
                kept,
            )
            .await;
        }
        if inbound.v != Some(CONTRACT.encoding.frame_version) {
            if !self.hello {
                // An end on another protocol (protocol 1 sent no v) is told
                // that, so it shows the site needs updating.
                let other =
                    inbound.t == "hello" && inbound.body["protocol"] != json!(CONTRACT.protocol);
                return Some(if other {
                    Close::UnsupportedProtocol
                } else {
                    Close::BadFrame
                });
            }
            self.error("version_unsupported", Some(inbound.seq));
            return None;
        }
        if !self.hello {
            if inbound.t != "hello" {
                self.error("not_ready", Some(inbound.seq));
                return None;
            }
            return self.hello(inbound.body).await;
        }
        // Her host's link carries nothing but the heartbeat and acks.
        if self.host {
            match inbound.t.as_str() {
                "ping" if !answered => self.reply(frame("pong", json!({}))),
                "ping" | "ack" | "pong" => {}
                _ => self.error("bad_frame", Some(inbound.seq)),
            }
            return None;
        }
        match inbound.t.as_str() {
            "input" => self.input(inbound).await,
            "presence" => self.presence(inbound).await,
            "run.resume" => self.resume(inbound).await,
            "playback.observe" if self.playback => self.observe(inbound).await,
            "playback.end" if self.playback => self.playback_end(inbound).await,
            "speech.delivered" if self.playback => self.delivered(inbound).await,
            "touch.appraise" if self.touch => self.appraise(inbound).await,
            "touch" if self.touch => self.touched(inbound).await,
            "outfit.wear" if self.worn.is_some() => self.wear(inbound).await,
            "work.recall" if self.experience => self.recall(inbound),
            "experience" if self.experience => self.experienced(inbound).await,
            "moment" if self.moments => self.moment(inbound).await,
            "stream.event" if self.streams => self.stream_event(&inbound),
            // No state of a child's is registered yet: one is ignored.
            "stream.state" if self.streams => {}
            "now.session" if self.now_sessions => self.now_session(inbound).await,
            "now.drop" if self.now_sessions => self.now_drop(inbound).await,
            "node.forget" if self.nodes => self.forget_node(inbound).await,
            "proposal.answer" if self.proposals.is_some() => self.answer_proposal(inbound).await,
            "card.answer" if self.cards => self.answer_card(inbound).await,
            // Taken whatever this link said: a run's end may come after its
            // owner turned the switch off (the request must be this device's).
            "act.result" => self.act_result(inbound).await,
            "link.versions" if self.versions.is_some() => self.versions_said(text, inbound).await,
            "call.offer" | "call.ask" | "call.cancel" | "call.result" | "call.accepted"
            | "call.progress" | "call.event"
                if self.calls =>
            {
                if !self.call_frame(text, inbound).await {
                    // Not acked, so the child sends it again.
                    self.heard = heard;
                    self.let_go = true;
                }
            }
            "ping" if !answered => self.reply(frame("pong", json!({}))),
            "ping" | "ack" | "pong" => {}
            // A sync family's frame: her log's relay takes it while she
            // syncs; a link whose welcome said sync off is told that.
            t if self.sync && myriad_her_link::needs_sync(t) => {
                return self.relayed(text, inbound.seq).await;
            }
            t if !self.sync && myriad_her_link::needs_sync(t) => {
                tracing::info!(device = %self.device.id, t, code = "sync_off", "[link] a frame of her log was answered with an error");
                self.error("sync_off", Some(inbound.seq))
            }
            t if CONTRACT.frames.contains_key(t) => self.error("bad_frame", Some(inbound.seq)),
            _ => self.error("unknown_frame", Some(inbound.seq)),
        }
        None
    }

    /// A hello of it was taken: the app on it speaks this protocol.
    async fn app_current(&self) {
        if let Err(error) = devices::app_outdated(&self.db, &self.device.id, false).await {
            tracing::warn!(%error, device = %self.device.id, "[link] that the app is current could not be kept");
        }
    }

    async fn hello(&mut self, body: Value) -> Option<Close> {
        let Ok(hello) = serde_json::from_value::<Hello>(body) else {
            return Some(Close::BadFrame);
        };
        if hello.protocol != CONTRACT.protocol {
            return Some(Close::UnsupportedProtocol);
        }
        match hello.role.as_str() {
            "child" => {}
            // An app from before the device she lives on dialled as a child
            // too: told to update, as for another protocol.
            "host" => {
                tracing::info!(device = %self.device.id, "[link] a hello as her host, from an app before the links were one");
                return Some(Close::UnsupportedProtocol);
            }
            _ => return Some(Close::BadFrame),
        }
        if !CONTRACT.surfaces.contains(&hello.surface) {
            return Some(Close::BadFrame);
        }
        // Where she lives, as it stands now: a child of a her who is moving
        // or lives elsewhere is not welcomed (the upgrade is refused the same).
        let lease = match crate::services::persona_sync::lease::read(&self.db).await {
            Ok(lease) => lease,
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not read her host lease");
                return Some(Close::Unavailable);
            }
        };
        let mut capabilities: Vec<String> = Vec::new();
        for capability in &hello.capabilities {
            if CONTRACT.capabilities.contains(capability)
                && !NOT_YET.contains(&capability.as_str())
                && !capabilities.contains(capability)
            {
                capabilities.push(capability.clone());
            }
        }
        // What this link may do, by name only: a reconnect that changed it
        // tells a changed setting from a reset link.
        tracing::debug!(device = %self.device.id, ?capabilities, "[link] hello capabilities granted");
        let dropped: Vec<&String> = hello
            .capabilities
            .iter()
            .filter(|capability| !capabilities.contains(capability))
            .collect();
        if !dropped.is_empty() {
            tracing::debug!(device = %self.device.id, ?dropped, "[link] hello capabilities not taken");
        }
        // The device she lives on, as her host (H3e-7).
        if let Some(lease) = lease
            .as_ref()
            .filter(|lease| lease.lives_on(&self.device.id))
        {
            return self.host_hello(&hello, lease, &capabilities).await;
        }
        match lease.as_ref().map(|lease| lease.place()) {
            None
            | Some(
                crate::services::persona_sync::lease::Where::Here
                | crate::services::persona_sync::lease::Where::MindOn(_),
            ) => {}
            Some(crate::services::persona_sync::lease::Where::Moving) => {
                return Some(Close::HostFrozen);
            }
            Some(_) => return Some(Close::HostMoved),
        }
        self.hello = true;
        self.app_current().await;
        // Its app as its hello says it; what it runs comes after, when it
        // says its versions (`link.versions`), or never, from an app before.
        let app = hello.app.as_ref().and_then(|app| {
            Some(json!({
                "name": app.get("name")?.as_str()?,
                "version": app.get("version")?.as_str()?,
            }))
        });
        if let Err(error) = devices::versions_heard(&self.db, &self.device.id, app).await {
            tracing::warn!(%error, device = %self.device.id, "[link] its app's version could not be kept");
        }
        crate::services::agent::alive::linked(crate::services::agent::alive::Hello {
            device_id: &self.device.id,
            name: &self.device.name,
            protocol: hello.protocol,
            app: hello.app.as_ref().and_then(|app| {
                Some((app.get("name")?.as_str()?, app.get("version")?.as_str()?))
            }),
            declared: &hello.capabilities,
            granted: &capabilities,
        });
        let mut told = Vec::new();
        for turn in turns::recent(&self.device.id, turns::TOLD_IN_WELCOME) {
            let Some(run) = get_live_run_for_user(&turn.run_id, self.owner).await else {
                continue;
            };
            let (_, last_sequence, completed) = run.snapshot().await;
            let mut told_turn = json!({
                "turnId": turn.turn_id,
                "runId": turn.run_id,
                "lastSequence": last_sequence,
                "completed": completed,
            });
            if let Some(session_id) = turn.session_id {
                told_turn["sessionId"] = session_id.into();
            }
            told.push(told_turn);
        }
        // Her log, her lease and the lent chats flow on this link only while
        // the owner syncs her and the site keeps her log.
        let settings = crate::services::her_log::current_settings();
        let sync = match crate::services::her_log::pen::in_play(
            &self.db,
            &settings,
            Some(self.owner),
        )
        .await
        {
            Ok(on) => on,
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] whether she syncs could not be read; welcomed with sync off");
                false
            }
        };
        self.sync = sync;
        let mut welcome = json!({
            "protocol": CONTRACT.protocol,
            "sync": if sync { "on" } else { "off" },
            "role": "host",
            "host": "site",
            "deviceId": self.device.id,
            "deviceName": self.device.name,
            "lineage": lease.as_ref().map(|lease| lease.lineage.clone()),
            "hostEpoch": lease.as_ref().map(|lease| lease.epoch),
            "heartbeatMs": self.timing.heartbeat.as_millis() as u64,
            "capabilities": &capabilities,
            "turns": told,
            "serverTime": crate::clock::now().timestamp_millis(),
        });
        // The account's one partner id, minted here the first time: only to
        // an end that knows the field. Every side of her log for this
        // account goes by it; a device still on another id moves to it in
        // its own core before it syncs.
        if capabilities
            .iter()
            .any(|capability| capability == "partner")
        {
            match crate::services::her_log::partner_id(&self.db, self.owner).await {
                Ok(partner) => {
                    welcome["partner"] = json!(partner);
                    talk_under_partner(self.db.clone());
                }
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] the account's partner id could not be read; welcomed without it");
                }
            }
        }
        self.reply(frame("welcome", welcome));
        // Both listed versions: the site says what it runs, and reads what
        // the end says it runs when it does.
        if capabilities
            .iter()
            .any(|capability| capability == super::versions::CAPABILITY)
        {
            self.versions = Some(super::versions::Listed {
                declared: hello.capabilities.clone(),
                granted: capabilities.clone(),
            });
            match super::versions::ours() {
                Some(ours) => self.reply(frame("link.versions", ours)),
                None => tracing::info!(
                    device = %self.device.id,
                    "[link] the site's core commit was not read at build: it says no versions of its own"
                ),
            }
        }
        if sync {
            let abi = crate::services::her_log::relay::peer_abi(&capabilities);
            self.relay = Some(
                crate::services::her_log::relay::Session::of(&capabilities)
                    .on_link(self.registered),
            );
            // An end that keeps no log is no side of hers: it is not
            // counted among the sides that read a row, nor told of the
            // site's own rows; of the sync families it takes where her mind
            // is (`lease.epoch`), which goes to every device.
            let keeps_log = crate::services::her_log::relay::keeps_log(&capabilities);
            self.keeps_log = keeps_log;
            if keeps_log {
                // Which core this side of hers reads; once every side reads a
                // rule's rows and `node.standing`, what the site kept of them
                // on its side goes too.
                match crate::services::her_log::relay::remember_side(
                    &self.db,
                    self.owner,
                    &self.device.id,
                    abi,
                )
                .await
                {
                    Ok(()) => {
                        let db = self.db.clone();
                        let owner = self.owner;
                        tokio::spawn(async move {
                            match crate::services::agent::merope::memory_nodes::share::share_kept(
                                &db, owner,
                            )
                            .await
                            {
                                Ok(0) => {}
                                Ok(shared) => tracing::info!(
                                    shared,
                                    "[link] what was kept on the site's side is shared now"
                                ),
                                Err(error) => tracing::warn!(
                                    %error,
                                    "[link] what was kept on the site's side is not shared yet"
                                ),
                            }
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, device = %self.device.id, "[link] which core this side reads is not kept");
                    }
                }
                // What the site writes itself is told on this link from now
                // on, as rows another end sends are.
                crate::services::her_log::wrote::listen(&self.db).await;
            }
            super::takes_log(&self.device.id, self.registered, self.tx.clone(), keeps_log);
            // What a group or a private chat says may be lent to her mind
            // here while this device holds her (`her_log::lend`), when it
            // said it thinks with lends (`lend`). Each lend goes once, as a
            // reliable frame; its ack makes it her mind's.
            if keeps_log && capabilities.iter().any(|capability| capability == "lend") {
                let (lend_tx, mut lent) = tokio::sync::mpsc::unbounded_channel();
                self.lends = Some(crate::services::her_log::lend::open(
                    &self.device.id,
                    lend_tx,
                ));
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    while let Some(one) = lent.recv().await {
                        let outgoing = Outgoing {
                            t: one.t,
                            id: one.id,
                            body: one.body,
                        };
                        if tx.send(outgoing).await.is_err() {
                            break;
                        }
                    }
                });
            }
            // Where her mind is, and to a holder coming back after the
            // server took her over, the takeover.
            match crate::services::her_log::relay::welcome(&self.db, &settings, &self.device.id)
                .await
            {
                Ok(out) => self.deliver(out),
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] where her mind is could not be told");
                }
            }
        }
        self.playback = capabilities
            .iter()
            .any(|capability| capability == "playback");
        self.touch = capabilities.iter().any(|capability| capability == "touch");
        self.senses = super::senses::Senses::of(&capabilities);
        // What it does for the owner comes up; what is written is told on its link.
        if capabilities
            .iter()
            .any(|capability| capability == "experience")
        {
            self.experience = true;
            super::takes_experience(&self.device.id, self.registered, self.tx.clone());
        }
        // What its senses see for her comes up, and her nodes made of it go down.
        self.moments = capabilities
            .iter()
            .any(|capability| capability == "moments");
        self.images = capabilities.iter().any(|capability| capability == "images");
        self.deputy = capabilities
            .iter()
            .any(|capability| capability == crate::services::her_log::deputy::CAPABILITY);
        self.streams = capabilities
            .iter()
            .any(|capability| capability == "streams");
        self.now_sessions = capabilities
            .iter()
            .any(|capability| capability == "now.sessions");
        self.now_sessions2 = capabilities
            .iter()
            .any(|capability| capability == "now.sessions2");
        self.now_choices = capabilities
            .iter()
            .any(|capability| capability == "now.choices");
        self.cards = capabilities.iter().any(|capability| capability == "cards")
            && capabilities
                .iter()
                .any(|capability| capability == "conversations.live");
        if capabilities.iter().any(|capability| capability == "nodes") {
            self.nodes = true;
            self.tell_nodes().await;
        }
        // Her lines for the app: what is still waiting goes again, after welcome.
        if capabilities.iter().any(|capability| capability == "say") {
            self.takes_say = true;
            super::takes_say(
                &self.device.id,
                self.registered,
                self.tx.clone(),
                self.playback,
            );
            for (id, body) in super::say::pending(&self.device.id) {
                self.reply(Outgoing::reliable("say", id, body));
            }
        }
        if let Some(mood) = current_mood(&self.db, self.owner).await {
            self.reply(mood);
        }
        // The set it wears: its own, or, the first time, the one it starts with.
        if capabilities
            .iter()
            .any(|capability| capability == "wardrobe")
        {
            let worn = super::outfit::put(&self.db, self.owner, &self.device.id, None)
                .await
                .ok()
                .flatten();
            if let Some(worn) = &worn {
                self.reply(super::outfit::frame(worn));
            }
            self.worn = Some(worn);
            // Her wardrobe, read only, to choose from there.
            if capabilities
                .iter()
                .any(|capability| capability == "wardrobe.list")
            {
                let listed = super::outfit::current_list(&self.db).await;
                self.reply(super::outfit::list_frame(listed.clone()));
                self.wardrobe = Some(listed);
            }
        }
        // How names are read aloud, for what it sends to its own voice.
        if self.streams {
            self.tell_readings().await;
        }
        // Her recent conversations, for the app to show (they stay here).
        if capabilities
            .iter()
            .any(|capability| capability == "conversations")
        {
            // Kept current, and with her lines said outside a chat (D37).
            let live = capabilities
                .iter()
                .any(|capability| capability == "conversations.live");
            let changes = if live {
                super::conversations::changes(&self.db, self.owner)
                    .await
                    .unwrap_or_default()
            } else {
                String::new()
            };
            match super::conversations::recent_with(&self.db, self.owner, live, self.cards).await {
                Ok(sessions) => {
                    if live {
                        self.live = Some(Live {
                            changes,
                            told: told_conversations(&sessions),
                        });
                    }
                    self.reply(super::conversations::frame(
                        sessions,
                        CONTRACT.limits.max_frame_bytes,
                    ))
                }
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] could not read recent conversations");
                    if live {
                        self.live = Some(Live::default());
                    }
                }
            }
        }
        // The owner lets the site ask it to act: what it was asked and has
        // not acked goes again.
        if capabilities.iter().any(|capability| capability == "act") {
            self.acts = true;
            super::act::linked(&self.device.id);
            super::takes_acts(
                &self.device.id,
                self.registered,
                self.tx.clone(),
                self.device.name.clone(),
            );
            for (id, body) in super::act::pending(&self.device.id) {
                self.reply(Outgoing::reliable("act.request", id, body));
            }
        }
        // Her calls: it says what it can be asked to do once welcomed.
        if capabilities.iter().any(|capability| capability == "calls") {
            self.calls = true;
            super::takes_calls(
                &self.device.id,
                self.registered,
                self.tx.clone(),
                self.device.name.clone(),
            );
        }
        // Her proposals as cards there.
        if capabilities
            .iter()
            .any(|capability| capability == "proposals")
        {
            self.proposals = Some(Vec::new());
            self.tell_proposals(true).await;
        }
        // Her mood as it changes, and the site's notifications about her
        // for a child that shows notifications.
        if let Some(manager) = get_notification_manager() {
            let events = manager.subscribe();
            let notify = capabilities.iter().any(|capability| capability == "notify");
            // Reminders due on the site, while the owner is using her here.
            let reminders = (notify
                && capabilities
                    .iter()
                    .any(|capability| capability == "reminders"))
            .then(|| self.device.id.clone());
            let task = tokio::spawn(follow_events(
                self.tx.clone(),
                self.owner,
                events,
                notify,
                reminders,
            ));
            self.moods = Some(task.abort_handle());
        }
        tracing::info!(device = %self.device.id, "[link] hello");
        None
    }

    /// The device she lives on (`lease` names it): welcomed as her host
    /// (host app) only while it holds her lease at the epoch it heard;
    /// otherwise she moved (it lets its copy go). It is told at once if she
    /// is frozen there for a move.
    async fn host_hello(
        &mut self,
        hello: &Hello,
        lease: &crate::services::persona_sync::lease::Lease,
        capabilities: &[String],
    ) -> Option<Close> {
        // The epoch it heard is one of its holding: freezing her there for
        // a move and thawing her move the epoch on, not her.
        let holds = hello
            .host_epoch
            .is_none_or(|epoch| (lease.since..=lease.epoch).contains(&epoch));
        if !holds {
            tracing::info!(device = %self.device.id, epoch = lease.epoch, heard = ?hello.host_epoch, "[link] a host that does not hold her lease: she moved");
            return Some(Close::HostMoved);
        }
        self.hello = true;
        self.app_current().await;
        self.host = true;
        let frozen = lease
            .moving
            .as_ref()
            .filter(|moving| lease.frozen && moving.from == self.device.id);
        super::takes_host(
            &self.device.id,
            self.registered,
            self.tx.clone(),
            frozen.map(|moving| moving.id.clone()),
        );
        let mut welcome = json!({
            "protocol": CONTRACT.protocol,
            // Her host's link carries nothing of the sync families.
            "sync": "off",
            "role": "host",
            "host": "app",
            "deviceId": self.device.id,
            "deviceName": self.device.name,
            "lineage": lease.lineage,
            "hostEpoch": lease.epoch,
            "heartbeatMs": self.timing.heartbeat.as_millis() as u64,
            // As accepted, on every link alike (the site's core reads her
            // log's merge, split and retract rows: log2 is taken).
            "capabilities": capabilities,
            "turns": [],
            "serverTime": crate::clock::now().timestamp_millis(),
        });
        // The device she lives on gets the account's partner id too, only
        // here (it holds her lease at the epoch it said): it moves to it while
        // her writes are stopped, so she comes back under the id the site
        // holds.
        if capabilities
            .iter()
            .any(|capability| capability == "partner")
        {
            match crate::services::her_log::partner_id(&self.db, self.owner).await {
                Ok(partner) => {
                    welcome["partner"] = json!(partner);
                    talk_under_partner(self.db.clone());
                }
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] the account's partner id could not be read; her host is welcomed without it");
                }
            }
        }
        self.reply(frame("welcome", welcome));
        if let Some(moving) = frozen {
            self.reply(frame("host.freeze", freeze_body(moving)));
        }
        tracing::info!(device = %self.device.id, epoch = lease.epoch, "[link] her host is linked");
        None
    }

    async fn input(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(turn_id) = inbound.id else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !valid_id(&turn_id) {
            self.error("bad_id", Some(seq));
            return;
        }
        let Ok(input) = serde_json::from_value::<Input>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        // A resend: the turn already has its run.
        if let Some(turn) = turns::find(&self.db, &self.device.id, &turn_id).await {
            self.reply(accepted(&turn, true));
            return;
        }
        if !CONTRACT.surfaces.contains(&input.surface) {
            self.reject(&turn_id, "surface_unsupported");
            return;
        }
        if input.text.trim().is_empty() {
            self.reject(&turn_id, "empty_input");
            return;
        }
        if input.text.chars().count() > CONTRACT.limits.max_text_chars {
            self.reject(&turn_id, "input_too_long");
            return;
        }
        // Saying something on the app is using her there.
        crate::services::agent::consciousness::native_used(self.owner, &self.device.id);
        let request = ProcessRequest {
            input: input.text,
            context: Some(ProcessContext {
                mode: Some(AgentInteractionMode::Chat),
                session_id: input.session_id,
                rig_state: input.rig_state,
                // Answered with what she senses there: the app's own, and
                // what the owner showed her, as the site's chat attaches it.
                custom_data: with_images(
                    crate::services::agent::consciousness::native_senses(
                        self.owner,
                        &self.device.id,
                    ),
                    if self.images {
                        input.images
                    } else {
                        Vec::new()
                    },
                ),
                on_device: Some(self.device.id.clone()),
                ..Default::default()
            }),
        };
        let run = match start_for_user(self.db.clone(), self.owner, request).await {
            Ok(run) => run,
            Err(error) => {
                let code = match error.code() {
                    Some(code) if code != "unmapped" => code.to_string(),
                    _ if error.status().is_server_error() => "internal_error".to_string(),
                    _ => "bad_frame".to_string(),
                };
                tracing::info!(device = %self.device.id, %code, "[link] input refused");
                self.reject(&turn_id, &code);
                return;
            }
        };
        // Answered on the device: the site does not notify about it (the
        // run is so from its start, `on_device`).
        let turn = Turn {
            turn_id,
            run_id: run.run_id().to_string(),
            session_id: run.session_id().map(str::to_string),
        };
        turns::remember(&self.db, &self.device.id, self.owner, turn.clone()).await;
        self.reply(accepted(&turn, false));
        self.follow(turn, run, 0);
    }

    async fn presence(&mut self, inbound: Inbound) {
        if !inbound.body.get("presence").is_some_and(Value::is_object) {
            self.error("bad_frame", Some(inbound.seq));
            return;
        }
        // As on the site: with her persona off nothing is remembered.
        if merope::is_enabled().await {
            // Only what the child said it senses.
            let arrived = crate::services::agent::consciousness::remember_native_presence(
                self.owner,
                &self.device.id,
                &self.senses.admit(&inbound.body),
            );
            // Arriving on the app is arriving: the same greeting as a page.
            if arrived {
                merope::spawn_presence(self.owner);
            }
        }
    }

    async fn resume(&mut self, inbound: Inbound) {
        let Ok(resume) = serde_json::from_value::<Resume>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if !valid_id(&resume.turn_id) {
            self.error("bad_id", Some(inbound.seq));
            return;
        }
        // Only this device's own turns, whatever run id it names.
        let turn = turns::find(&self.db, &self.device.id, &resume.turn_id)
            .await
            .filter(|turn| resume.run_id.as_ref().is_none_or(|id| *id == turn.run_id));
        let Some(turn) = turn else {
            self.reject(&resume.turn_id, "turn_unknown");
            return;
        };
        match get_run_for_user(&turn.run_id, self.owner).await {
            // A child that never read the run's run.accepted (it was answered
            // with an error, or could not read it) knows neither its run nor
            // the session the host began: it hears them again as a resend
            // the host already had, and asks once more with the run id.
            Ok(Some(_)) if resume.run_id.is_none() => self.reply(accepted(&turn, true)),
            Ok(Some(run)) => self.follow(turn, run, resume.after_seq),
            Ok(None) => self.reject(&resume.turn_id, "turn_unknown"),
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not load a run");
                self.reject(&resume.turn_id, "internal_error");
            }
        }
    }

    /// Sends the turn's run from after `after_seq`, instead of anything that
    /// was already sending it.
    fn follow(&mut self, turn: Turn, run: Arc<AgentRun>, after_seq: u64) {
        let key = turn.turn_id.clone();
        if let Some(previous) = self.follows.remove(&key) {
            previous.abort();
        }
        self.follows.retain(|_, task| !task.is_finished());
        self.directions.retain(|_, task| !task.is_finished());
        // Her director's refinements of the reply, once per run, while it is said.
        if self.playback && !self.directions.contains_key(&turn.run_id) {
            let task = tokio::spawn(super::body::follow_direction(
                self.tx.clone(),
                turn.clone(),
                run.clone(),
            ));
            self.directions
                .insert(turn.run_id.clone(), task.abort_handle());
        }
        let task = tokio::spawn(follow_run(self.tx.clone(), turn, run, after_seq));
        self.follows.insert(key, task.abort_handle());
    }

    /// The live run one of this device's turns started, for a body frame
    /// that names it; `None` (and the error sent) when it names another.
    async fn own_run(&mut self, run_id: &str, frame_seq: u64) -> Option<(Turn, Arc<AgentRun>)> {
        let Some(turn) = turns::by_run(&self.device.id, run_id) else {
            self.error("not_this_device", Some(frame_seq));
            return None;
        };
        // A run already gone has nothing left to direct.
        let run = get_live_run_for_user(run_id, self.owner).await?;
        Some((turn, run))
    }

    /// `playback.observe`: where saying the reply has got to, for her director.
    async fn observe(&mut self, inbound: Inbound) {
        let Ok(observed) = serde_json::from_value::<super::body::Observe>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if observed.upcoming_text.len() > super::body::UPCOMING_BYTES
            || observed.rig.to_string().len() > super::body::RIG_BYTES
        {
            self.error("too_large", Some(inbound.seq));
            return;
        }
        if let Some((_, run)) = self.own_run(&observed.run_id, inbound.seq).await {
            run.playback_direction.observe(
                crate::services::agent::playback_direction::PlaybackObservation {
                    upcoming_text: observed.upcoming_text,
                    rig: observed.rig,
                },
            );
        }
    }

    /// `playback.end`: the reply is said, or stopped being said.
    async fn playback_end(&mut self, inbound: Inbound) {
        let Ok(ended) = serde_json::from_value::<super::body::End>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if let Some((_, run)) = self.own_run(&ended.run_id, inbound.seq).await {
            run.playback_direction.close();
        }
    }

    /// `speech.delivered`: how much of her reply or line was said aloud. One
    /// cut off is marked in her history, so her next turn knows where she
    /// stopped.
    async fn delivered(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound.id.filter(|id| valid_id(id)) else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(delivered) = serde_json::from_value::<super::body::Delivered>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !self.taken.insert(id) {
            return;
        }
        let by = delivered.by().unwrap_or("unknown");
        if let Some(run_id) = &delivered.run_id {
            let Some(turn) = turns::by_run(&self.device.id, run_id) else {
                self.error("not_this_device", Some(seq));
                return;
            };
            if delivered.interrupted {
                let session = match turn.session_id.clone() {
                    Some(session) => Some(session),
                    None => get_run_for_user(run_id, self.owner)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|run| run.session_id().map(str::to_string)),
                };
                if let Some(session) = session {
                    let heard = delivered.spoken_chars.min(delivered.total_chars);
                    let (db, run_id) = (self.db.clone(), run_id.clone());
                    mark_cut_off(self.device.id.clone(), by, "reply", move || {
                        let (db, session, run_id) = (db.clone(), session.clone(), run_id.clone());
                        async move {
                            crate::services::agent::sessions::mark_spoken_reply_cut_off_at(
                                &db,
                                &session,
                                &run_id,
                                Some(heard),
                            )
                            .await
                        }
                    })
                    .await;
                }
            }
        } else if let Some(say_id) = delivered.say_id.clone() {
            if !valid_id(&say_id) {
                self.error("bad_id", Some(seq));
                return;
            }
            // A line of hers cut off reads as her replies do: maybe not
            // heard to the end, and how much was.
            if delivered.interrupted {
                let heard = delivered.spoken_chars.min(delivered.total_chars);
                let (db, owner) = (self.db.clone(), self.owner);
                mark_cut_off(self.device.id.clone(), by, "line", move || {
                    let (db, say_id) = (db.clone(), say_id.clone());
                    async move {
                        merope::store::mark_line_cut_off(&db, owner, &say_id, Some(heard)).await
                    }
                })
                .await;
            }
        }
    }

    /// `touch.appraise`: contact going on with her figure on the app; she
    /// answers with how she takes it, within the touch time.
    async fn appraise(&mut self, inbound: Inbound) {
        let Ok(appraise) = serde_json::from_value::<super::body::Appraise>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if !valid_id(&appraise.touch_id) {
            self.error("bad_id", Some(inbound.seq));
            return;
        }
        // Only a window on screen can be touched.
        let shown =
            crate::services::agent::consciousness::native_presence(self.owner, &self.device.id)
                .is_some_and(|live| live.page_visible);
        if !shown {
            self.reply(super::body::reaction(&appraise.touch_id, None));
            return;
        }
        let (db, owner, tx, seq) = (self.db.clone(), self.owner, self.tx.clone(), inbound.seq);
        tokio::spawn(async move {
            let answer = match crate::services::agent::merope::api::touch::appraise_ongoing(
                &db,
                owner,
                &appraise.touch,
            )
            .await
            {
                Ok(reaction) => super::body::reaction(&appraise.touch_id, reaction),
                Err(_) => frame("error", json!({ "code": "bad_frame", "ref": seq })),
            };
            let _ = tx.send(answer).await;
        });
    }

    /// `work.recall`: the Work memories a run on the app starts from, as the
    /// site's own Work recalls them.
    fn recall(&mut self, inbound: Inbound) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Recall {
            request_id: String,
            query: String,
            #[serde(default)]
            stuck: bool,
            #[serde(default)]
            shown: Vec<String>,
        }
        let Ok(recall) = serde_json::from_value::<Recall>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if !valid_id(&recall.request_id) {
            self.error("bad_id", Some(inbound.seq));
            return;
        }
        if recall.query.chars().count() > CONTRACT.limits.max_text_chars {
            self.error("too_large", Some(inbound.seq));
            return;
        }
        let (db, owner, tx) = (self.db.clone(), self.owner, self.tx.clone());
        tokio::spawn(async move {
            let shown: Vec<String> = recall.shown.into_iter().take(16).collect();
            let memories =
                super::experience::recall(&db, owner, &recall.query, recall.stuck, &shown).await;
            let _ = tx
                .send(super::experience::recalled_frame(
                    &recall.request_id,
                    &memories,
                ))
                .await;
        });
    }

    /// `experience`: something the app did for the owner, to become part of
    /// her. Taken once it is written; a resend of one already written is
    /// told so again.
    async fn experienced(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound.id.filter(|id| valid_id(id)) else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(experience) = serde_json::from_value::<super::experience::Experience>(inbound.body)
        else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !experience.readable() {
            self.error("bad_frame", Some(seq));
            return;
        }
        if super::experience::was_taken(&self.db, &self.device.id, &id).await {
            self.reply(super::experience::taken_frame(&id));
            return;
        }
        // Another copy is being written; it is told when that is done.
        if !super::experience::begin(&self.device.id, &id) {
            return;
        }
        tokio::spawn(super::experience::write(
            self.db.clone(),
            self.owner,
            self.device.id.clone(),
            id,
            experience,
        ));
    }

    /// `moment`: what the app saw for her, to reach her as her own event.
    /// Taken once it is written; a resend of one already written is told so
    /// again and reaches her no second time.
    /// A child's event (`streams`): the host reads `link.dropped`, a frame
    /// it dropped, and `log.refused`, rows of her log it did not take, and
    /// counts them; any other it ignores. The core checked its fields
    /// against the registration.
    fn stream_event(&mut self, inbound: &Inbound) {
        if inbound.body["version"] != 1 {
            return;
        }
        match inbound.body["name"].as_str() {
            Some("link.dropped") => self.child_dropped(&inbound.body["body"]),
            Some("log.refused") => self.log_refused(inbound.id.as_deref(), &inbound.body["body"]),
            _ => {}
        }
    }

    /// `log.refused`: of a batch of her log this child settled, rows it did
    /// not take, by audience kind and reason. Logged and counted once per
    /// event (a batch told again after a reconnect is the same event); it
    /// carries nothing of a row, and nothing of one is kept. Only from an
    /// end that keeps her log, the only one that is sent rows.
    fn log_refused(&self, id: Option<&str>, told: &Value) {
        let (Some(id), Some(kind), Some(reason), Some(rows)) = (
            id,
            told["kind"].as_str(),
            told["reason"].as_str(),
            told["rows"].as_u64(),
        ) else {
            return;
        };
        if !self.keeps_log {
            return;
        }
        if super::counts::log_refused(&self.device.id, id, kind, reason, rows) {
            tracing::info!(device = %self.device.id, kind, reason, rows, "[link] the child did not take rows of her log");
        }
    }

    /// `link.dropped`: a frame the child dropped, counted; a reliable one
    /// its ack covered is taken as not read.
    fn child_dropped(&mut self, told: &Value) {
        let (Some(t), Some(reason)) = (told["t"].as_str(), told["reason"].as_str()) else {
            return;
        };
        tracing::info!(device = %self.device.id, t, reason, "[link] the child dropped a frame");
        super::counts::dropped(&self.device.id, t, reason);
        self.acked_unread(t);
    }

    /// The child could not read a reliable frame of type `t` its ack
    /// covered: the last of that type acked, lately, is taken as not read.
    /// It is counted; a `say` the device cannot read is not sent to it
    /// again on this connection, so her next lines go where they are heard.
    fn acked_unread(&mut self, t: &str) {
        let Some((id, at)) = self.last_acked.get(t) else {
            return;
        };
        if at.elapsed() > UNREAD_WITHIN {
            return;
        }
        let Some(t) = CONTRACT
            .frames
            .get_key_value(t)
            .filter(|(_, spec)| spec.delivery == "reliable")
            .map(|(name, _)| name.as_str())
        else {
            return;
        };
        tracing::warn!(device = %self.device.id, t, id = %id, "[link] a reliable frame acked was not read by the child");
        super::counts::unread(&self.device.id, t);
        if t == "say" && self.takes_say {
            self.takes_say = false;
            super::stops_say(&self.device.id, self.registered);
        }
    }

    async fn moment(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound.id.filter(|id| valid_id(id)) else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(mut moment) = serde_json::from_value::<super::moment::Moment>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !moment.readable() {
            self.error("bad_frame", Some(seq));
            return;
        }
        moment.keep_screen_fields();
        if super::moment::was_taken(&self.db, &self.device.id, &id).await {
            self.reply(super::moment::taken_frame(&id));
            return;
        }
        if !super::moment::begin(&self.device.id, &id) {
            return;
        }
        let written = super::moment::write(&self.db, self.owner, &self.device.id, &id).await;
        super::moment::end(&self.device.id, &id);
        match written {
            // Another agent's session is told by her link's `now` family and
            // kept by rules (`merope::sessions`): one an app that does not
            // tell sessions yet sends is taken, never judged one by one.
            Ok(()) if moment.kind == crate::services::agent::merope::gates::PEER_AGENT_EVENT => {
                tracing::debug!(device = %self.device.id, "[link] another agent's moment taken, not handed to her");
                self.reply(super::moment::taken_frame(&id));
            }
            // Taken either way; it reaches her only when it is news.
            Ok(()) => {
                match super::moment_repeats::pass(&self.device.id, &moment) {
                    super::moment_repeats::Passing::Reaches => {
                        tracing::info!(device = %self.device.id, kind = %moment.kind, "[link] moment taken");
                        super::moment::hand_over(self.owner, &self.device.id, &id, moment);
                    }
                    held => {
                        tracing::debug!(device = %self.device.id, kind = %moment.kind, ?held, "[link] moment taken, not handed to her");
                    }
                }
                self.reply(super::moment::taken_frame(&id));
            }
            // Not taken: the child keeps it and sends it again on its next link.
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not write a moment");
            }
        }
    }

    /// One of the owner's coding-agent sessions on this device changed: read
    /// by the core's rules, kept on her nodes, answered `now.taken`. Not
    /// kept: the device sends it again on its next link.
    async fn now_session(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound
            .id
            .filter(|id| id.starts_with("ns_") && valid_id(id))
        else {
            self.error("bad_id", Some(seq));
            return;
        };
        let listed = myriad_her_link::now::Listed {
            sessions2: self.now_sessions2,
            choices: self.now_choices,
        };
        let session = match myriad_her_link::now::read_listed(&inbound.body, listed) {
            Ok(session) => session,
            Err(refusal) => {
                tracing::debug!(device = %self.device.id, detail = %refusal.detail, "[link] now.session refused");
                self.error("bad_frame", Some(seq));
                return;
            }
        };
        if super::now::was_taken(&self.db, &self.device.id, &id).await {
            self.reply(super::now::taken_frame(&id));
            return;
        }
        let kept = crate::services::agent::merope::sessions::take(
            &self.db,
            self.owner,
            &self.device.id,
            session,
            crate::services::agent::merope::sessions::Arrival {
                linked_at: self.linked_at,
                at: crate::clock::now().timestamp_millis(),
            },
        )
        .await;
        match kept {
            Ok(()) => match super::now::record(&self.db, self.owner, &self.device.id, &id).await {
                Ok(()) => self.reply(super::now::taken_frame(&id)),
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] a session's change was kept, its id was not")
                }
            },
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not keep a session's change")
            }
        }
    }

    /// The owner stopped this device watching their sessions: what was kept
    /// of that grant is forgotten for good, then answered `now.taken`.
    async fn now_drop(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound
            .id
            .filter(|id| id.starts_with("nd_") && valid_id(id))
        else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(drop) = myriad_her_link::now::read_drop(&inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        match crate::services::agent::merope::sessions::forget_grant(
            &self.db,
            self.owner,
            &self.device.id,
            &drop.grant,
        )
        .await
        {
            Ok(()) => {
                if let Err(error) =
                    super::now::record(&self.db, self.owner, &self.device.id, &id).await
                {
                    tracing::warn!(%error, device = %self.device.id, "[link] a dropped grant's id was not kept");
                }
                self.reply(super::now::taken_frame(&id));
            }
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not forget a dropped grant")
            }
        }
    }

    /// Her nodes as they are now, to a child that takes them.
    async fn tell_nodes(&mut self) {
        if let Some(frame) = super::nodes::current(&self.db, self.owner).await {
            self.reply(frame);
        }
    }

    /// Whether the owner's nodes changed, from what was heard and what is
    /// queued behind it.
    fn nodes_changed(
        &self,
        heard: Result<i32, tokio::sync::broadcast::error::RecvError>,
        changed: &mut tokio::sync::broadcast::Receiver<i32>,
    ) -> bool {
        use tokio::sync::broadcast::error::{RecvError, TryRecvError};
        let mut read = match heard {
            Ok(owner) => owner == self.owner,
            Err(RecvError::Lagged(_)) => true,
            Err(RecvError::Closed) => false,
        };
        loop {
            match changed.try_recv() {
                Ok(owner) => read |= owner == self.owner,
                Err(TryRecvError::Lagged(_)) => read = true,
                Err(TryRecvError::Empty | TryRecvError::Closed) => return read,
            }
        }
    }

    /// `node.forget`: the owner makes her forget one of her nodes. Deleted,
    /// then the nodes as they are now (also when it was gone already).
    async fn forget_node(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        if !inbound.id.as_deref().is_some_and(valid_id) {
            self.error("bad_id", Some(seq));
            return;
        }
        let Some(node) = super::nodes::forgotten(&inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        match crate::services::agent::merope::nodes::forget(&self.db, self.owner, node).await {
            // Gone: every link of the owner's hears the change, this one too.
            Ok(true) => {
                tracing::info!(device = %self.device.id, "[link] she forgot a node");
            }
            Ok(false) => self.tell_nodes().await,
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not forget a node");
                self.error("internal_error", Some(seq));
            }
        }
    }

    /// Her open proposals, sent when they changed since the child was told
    /// (or always, with `always`).
    async fn tell_proposals(&mut self, always: bool) {
        let Some(told) = self.proposals.clone() else {
            return;
        };
        let open = match super::proposals::open(&self.db, self.owner).await {
            Ok(open) => open,
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not read proposals");
                return;
            }
        };
        let digest = super::proposals::digest(&open);
        if always || told != digest {
            self.reply(super::proposals::frame(&open, &self.device.id));
            self.proposals = Some(digest);
        }
    }

    /// `proposal.answer`: the owner accepted or declined one of her
    /// proposals on the app.
    async fn answer_proposal(&mut self, inbound: Inbound) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            proposal_id: String,
            accept: bool,
            #[serde(default)]
            place: Option<String>,
        }
        let Ok(answer) = serde_json::from_value::<Answer>(inbound.body) else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        if !valid_id(&answer.proposal_id) {
            self.error("bad_id", Some(inbound.seq));
            return;
        }
        let answered = if answer.accept {
            match super::proposals::Place::of(answer.place.as_deref()) {
                Some(place) => {
                    super::proposals::accept(
                        &self.db,
                        self.owner,
                        &self.device.id,
                        &answer.proposal_id,
                        place,
                    )
                    .await
                }
                None => super::proposals::refused(&answer.proposal_id, "place_unknown"),
            }
        } else {
            super::proposals::decline(&self.db, self.owner, &answer.proposal_id).await
        };
        self.reply(answered);
        self.tell_proposals(false).await;
    }

    /// `card.answer`: the owner answered one of her cards on the app. Kept
    /// once however often it comes (by its id, and by card, version and
    /// action); then the conversation as it now stands.
    async fn answer_card(&mut self, inbound: Inbound) {
        #[derive(Deserialize)]
        struct Answer {
            card: String,
            action: String,
            version: String,
        }
        let seq = inbound.seq;
        // Sent again until acked, and kept once by what it answers: no
        // id needs remembering.
        if !inbound
            .id
            .as_deref()
            .is_some_and(|id| valid_id(id) && id.starts_with("ca_"))
        {
            self.error("bad_id", Some(seq));
            return;
        }
        let Ok(answer) = serde_json::from_value::<Answer>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        let answered = if !myriad_nodes::cards::id_ok(&answer.card)
            || !myriad_nodes::cards::word(&answer.action)
            || !valid_id(&answer.version)
        {
            crate::services::agent::merope::cards::Answered {
                kept: false,
                code: Some("card_unknown"),
                now: None,
            }
        } else {
            match crate::services::agent::merope::cards::answer(
                &self.db,
                self.owner,
                &answer.card,
                &answer.version,
                &answer.action,
            )
            .await
            {
                Ok(answered) => answered,
                Err(error) => {
                    tracing::warn!(%error, device = %self.device.id, "[link] an answer to a card was not kept");
                    crate::services::agent::merope::cards::Answered {
                        kept: false,
                        code: Some("internal_error"),
                        now: None,
                    }
                }
            }
        };
        let mut body = json!({ "card": answer.card, "kept": answered.kept });
        if let Some(code) = answered.code {
            body["code"] = code.into();
        }
        self.reply(Outgoing::latest("card.answered", body));
        // The conversation it is on, as it now stands: sent even when the
        // answer changed nothing (kept before, or to an older version).
        let before = self.live.as_ref().map(|live| live.changes.clone());
        self.keep_conversations().await;
        let after = self.live.as_ref().map(|live| live.changes.clone());
        if answered.kept && before == after {
            self.tell_card(&answer.card).await;
        }
    }

    /// The conversation whose lines hold `card` whole, as it stands now.
    async fn tell_card(&mut self, card: &str) {
        let read = super::conversations::recent_with(&self.db, self.owner, true, true).await;
        let Ok(sessions) = read else {
            return;
        };
        let holds = |session: &Value| {
            session["messages"].as_array().is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line["cardId"] == card && line.get("card").is_some())
            })
        };
        if let Some(session) = sessions.into_iter().find(holds)
            && let Some(frame) =
                super::conversations::one_frame(session, CONTRACT.limits.max_frame_bytes)
        {
            self.reply(frame);
        }
    }

    /// A frame of the call family from a child that listed `calls`, as the
    /// shared core reads it: one it refuses is a bad frame. `false` when it
    /// was left unread for the device's next link.
    async fn call_frame(&mut self, text: &str, inbound: Inbound) -> bool {
        let read = serde_json::from_str::<Value>(text)
            .is_ok_and(|frame| super::contract::core_check(&frame).is_ok());
        if !read {
            self.error("bad_frame", Some(inbound.seq));
            return true;
        }
        match inbound.t.as_str() {
            "call.offer" => {
                let offered = super::calls::offered(&inbound.body);
                super::calls::offer(&self.db, &self.device.id, self.registered, offered).await;
            }
            // Nothing is provided to be asked of the host yet; every ask
            // gets its one answer, never passed to another device.
            "call.ask" => {
                let taken_at = crate::clock::now().timestamp_millis().max(0) as u64;
                if let Some(answer) = super::calls::answer_ask(&inbound.body, taken_at) {
                    let code = answer.body["error"]["code"].as_str().unwrap_or_default();
                    tracing::info!(device = %self.device.id, code, "[link] a device's call was answered failed");
                    self.reply(answer);
                }
            }
            // How one of her calls came out, and a long one taken.
            "call.result" => {
                return super::calls_pending::result(
                    &self.db,
                    &self.device.id,
                    self.registered,
                    &inbound.body,
                )
                .await;
            }
            "call.accepted" => super::calls_pending::accepted(&self.device.id, &inbound.body),
            // Where a long one is, and pieces of a result that comes whole
            // in call.result: nothing she waits on. Nothing it asked runs on
            // the host: nothing to stop.
            _ => {}
        }
        true
    }

    /// `act.result`: what became of a request to act.
    async fn act_result(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound.id.filter(|id| valid_id(id)) else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(result) = serde_json::from_value::<super::act::ActResult>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !self.taken.insert(id) {
            return;
        }
        if let Err(code) = super::act::result(&self.db, self.owner, &self.device.id, result).await {
            self.error(code, Some(seq));
        }
        self.tell_proposals(false).await;
    }

    /// `outfit.wear`: the owner put a set of her wardrobe on her on the app.
    async fn wear(&mut self, inbound: Inbound) {
        let Some(outfit_id) = inbound
            .body
            .get("outfitId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            self.error("bad_frame", Some(inbound.seq));
            return;
        };
        match super::outfit::put(&self.db, self.owner, &self.device.id, Some(outfit_id)).await {
            Ok(Some(worn)) => {
                self.reply(super::outfit::frame(&worn));
                self.worn = Some(Some(worn));
            }
            Ok(None) => self.error("internal_error", Some(inbound.seq)),
            Err(_) => self.error("outfit_unknown", Some(inbound.seq)),
        }
    }

    /// `touch`: contact with her figure on the app has ended; she is told
    /// of it, and answers on the app.
    async fn touched(&mut self, inbound: Inbound) {
        let seq = inbound.seq;
        let Some(id) = inbound.id.filter(|id| valid_id(id)) else {
            self.error("bad_id", Some(seq));
            return;
        };
        let Ok(touched) = serde_json::from_value::<super::body::Touched>(inbound.body) else {
            self.error("bad_frame", Some(seq));
            return;
        };
        if !self.taken.insert(id) {
            return;
        }
        let live =
            crate::services::agent::consciousness::native_presence(self.owner, &self.device.id)
                .unwrap_or_default();
        if crate::services::agent::merope::api::touch::ended(
            self.owner,
            &touched.touch,
            &live,
            Some(&self.device.id),
        )
        .await
        .is_err()
        {
            self.error("bad_frame", Some(seq));
        }
    }

    /// Whether an announcement (and any queued behind it) is about this
    /// link's owner. One read covers them all; a lost one may be.
    fn changed_for_me(
        &self,
        heard: Result<i32, tokio::sync::broadcast::error::RecvError>,
        changed: &mut tokio::sync::broadcast::Receiver<i32>,
    ) -> bool {
        use tokio::sync::broadcast::error::{RecvError, TryRecvError};
        let mine = |owner: i32| owner == self.owner || owner == super::conversations::EVERYONE;
        let mut read = match heard {
            Ok(owner) => mine(owner),
            Err(RecvError::Lagged(_)) => true,
            Err(RecvError::Closed) => false,
        };
        loop {
            match changed.try_recv() {
                Ok(owner) => read |= mine(owner),
                Err(TryRecvError::Lagged(_)) => read = true,
                Err(TryRecvError::Empty | TryRecvError::Closed) => return read,
            }
        }
    }

    /// A child kept current: each of her conversations that changed since
    /// it was told goes as `conversation` (D37).
    async fn keep_conversations(&mut self) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let changes = match super::conversations::changes(&self.db, self.owner).await {
            Ok(changes) => changes,
            Err(error) => {
                tracing::debug!(%error, device = %self.device.id, "[link] could not check her conversations");
                return;
            }
        };
        if changes == live.changes {
            return;
        }
        let read = super::conversations::recent_with(&self.db, self.owner, true, self.cards).await;
        let sessions = match read {
            Ok(sessions) => sessions,
            Err(error) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not read recent conversations");
                return;
            }
        };
        let told = told_conversations(&sessions);
        let previous = self.live.take().map(|live| live.told).unwrap_or_default();
        // Oldest first, so the newest change is the last the child takes.
        for session in sessions.into_iter().rev() {
            let id = session["sessionId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            if previous.get(&id) == told.get(&id) {
                continue;
            }
            if let Some(frame) =
                super::conversations::one_frame(session, CONTRACT.limits.max_frame_bytes)
            {
                self.reply(frame);
            }
        }
        self.live = Some(Live { changes, told });
    }

    /// Every heartbeat: the child is still there, and the device still one.
    async fn beat(&mut self) -> Option<Close> {
        if self.wire.silent(self.timing.silence()) {
            return Some(Close::Timeout);
        }
        let owner = match crate::services::principal::site_owner_id(&self.db).await {
            Ok(owner) => owner,
            Err(error) => {
                tracing::warn!(%error, "[link] could not resolve the site owner");
                return None;
            }
        };
        match devices::recheck(&self.db, &self.device.id, owner).await {
            Ok(_) => {}
            Err(Refused::Revoked | Refused::Unknown) => return Some(Close::Revoked),
            Err(Refused::OwnerChanged | Refused::NoOwner) => return Some(Close::OwnerChanged),
            Err(Refused::Db(error)) => {
                tracing::warn!(%error, device = %self.device.id, "[link] could not recheck a device");
            }
        }
        if self.hello {
            self.reply(frame("ping", json!({})));
        }
        // Her temporary host's deputy, renewed every hour while it keeps up.
        if self.sync
            && let Some(session) = self.relay.as_mut()
        {
            let out = crate::services::her_log::relay::renew(
                &self.db,
                &crate::services::her_log::current_settings(),
                self.owner,
                &self.device.id,
                session,
                crate::clock::now().timestamp_micros(),
            )
            .await;
            self.deliver(out);
        }
        // What it wears changed on the host (its set's rig was made again,
        // or the set left her wardrobe).
        if let Some(told) = self.worn.clone() {
            let now = super::outfit::current(&self.db, &self.device.id).await;
            if now != told {
                if let Some(worn) = &now {
                    self.reply(super::outfit::frame(worn));
                }
                self.worn = Some(now);
            }
        }
        // Her wardrobe changed on the host.
        if let Some(told) = &self.wardrobe {
            let listed = super::outfit::current_list(&self.db).await;
            if *told != listed {
                self.reply(super::outfit::list_frame(listed.clone()));
                self.wardrobe = Some(listed);
            }
        }
        // How names are read changed on the host.
        if self.streams {
            self.tell_readings().await;
        }
        // Her proposals changed (a new one, or one answered elsewhere).
        self.tell_proposals(false).await;
        if self.takes_say {
            // Lines that could not be queued when said, and none that expired.
            let pending = super::say::pending(&self.device.id);
            let asked = super::act::pending(&self.device.id);
            let device = &self.device.id;
            self.unacked.retain(|(_, id)| {
                pending.iter().any(|(waiting, _)| waiting == id)
                    || asked.iter().any(|(waiting, _)| waiting == id)
                    // A lend waits for its ack too, which makes it her mind's.
                    || crate::services::her_log::lend::waiting(device, id)
            });
            for (id, body) in pending {
                if !self.said.contains(&id) {
                    self.reply(Outgoing::reliable("say", id, body));
                }
            }
        }
        // Requests to act that could not be queued when asked.
        if self.acts {
            for (id, body) in super::act::pending(&self.device.id) {
                if !self.said.contains(&id) {
                    self.reply(Outgoing::reliable("act.request", id, body));
                }
            }
        }
        None
    }

    /// The child's ack covers everything up to `ack` on this connection.
    /// The private messages lent that her mind took with it, to keep.
    fn acked(&mut self, ack: u64) -> Vec<crate::services::her_log::lend::ChatLent> {
        let device = &self.device.id;
        let mut kept = Vec::new();
        let (sent_as, last_acked) = (&mut self.sent_as, &mut self.last_acked);
        self.unacked.retain(|(seq, id)| {
            if *seq <= ack {
                if let Some(t) = sent_as.remove(id) {
                    last_acked.insert(t, (id.clone(), std::time::Instant::now()));
                }
                super::say::acked(device, id);
                super::act::acked(device, id);
                kept.extend(crate::services::her_log::lend::acked(device, id));
                false
            } else {
                true
            }
        });
        kept
    }

    /// The link is closed: stop sending, and the person is not there now
    /// (unless `gone` is false: another link of the device took over).
    fn finish(&mut self, gone: bool) {
        for (_, task) in self.follows.drain().chain(self.directions.drain()) {
            task.abort();
        }
        if let Some(task) = self.moods.take() {
            task.abort();
        }
        if gone {
            crate::services::agent::consciousness::forget_native_presence(
                self.owner,
                &self.device.id,
            );
        }
        // Pages of her log this link sent are on their way no more, whether
        // another link of the device took over or not: those are its own.
        super::counts::pages_closed(&self.device.id, self.registered);
        // Lent nothing more; what was lent here and not acked is the
        // site's again.
        if let Some(token) = self.lends.take() {
            let back = crate::services::her_log::lend::close(&self.device.id, token);
            if !back.is_empty() {
                let db = self.db.clone();
                tokio::spawn(async move {
                    crate::services::her_log::lend::give_back(
                        &db,
                        &crate::services::her_log::lend::Platforms,
                        back,
                    )
                    .await;
                });
            }
        }
    }
}

/// Marks what the app cut off in her history once it is kept there: a reply
/// is saved whole when its run ends and a line of hers once it was
/// delivered, and either can be stopped aloud before that. Tries now, then
/// every half second for a minute.
async fn mark_cut_off<F, Fut>(device: String, by: &str, what: &'static str, mark: F)
where
    F: Fn() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<bool, sea_orm::DbErr>> + Send,
{
    match mark().await {
        Ok(true) => tracing::info!(device = %device, by, what, "[link] cut off on the app"),
        Ok(false) => {
            let by = by.to_string();
            tokio::spawn(async move {
                for _ in 0..120 {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    match mark().await {
                        Ok(false) => continue,
                        Ok(true) => {
                            tracing::info!(device = %device, by, what, "[link] cut off on the app")
                        }
                        Err(error) => {
                            tracing::warn!(%error, device = %device, what, "[link] could not mark a cut-off")
                        }
                    }
                    return;
                }
            });
        }
        Err(error) => {
            tracing::warn!(%error, device = %device, what, "[link] could not mark a cut-off")
        }
    }
}

/// Each conversation as sent, by session id.
fn told_conversations(sessions: &[Value]) -> HashMap<String, String> {
    sessions
        .iter()
        .filter_map(|session| {
            Some((
                session["sessionId"].as_str()?.to_string(),
                session.to_string(),
            ))
        })
        .collect()
}

pub(super) fn accepted(turn: &Turn, duplicate: bool) -> Outgoing {
    let mut body = json!({
        "turnId": turn.turn_id,
        "runId": turn.run_id,
        "duplicate": duplicate,
    });
    if let Some(session_id) = &turn.session_id {
        body["sessionId"] = session_id.clone().into();
    }
    frame("run.accepted", body)
}

pub(super) fn mood_frame(mood: &MoodTransition, activity: &str) -> Outgoing {
    frame("mood", json!({ "mood": mood, "activity": activity }))
}

/// Her mood as it stands, while her persona is on.
async fn current_mood(db: &DatabaseConnection, owner: i32) -> Option<Outgoing> {
    if !merope::is_enabled().await {
        return None;
    }
    let state = merope::get_or_create_state(db, owner).await.ok()?;
    let affect = merope::store::affect_from_state(&state);
    let mood = MoodTransition::from_affect(
        &affect,
        &affect,
        "current",
        state.updated_at.timestamp_millis(),
    );
    Some(mood_frame(&mood, merope::current_activity(&state)))
}

/// Her mood as it changes outside a run (the appraisal of what they said
/// lands after the reply, a Work outcome moves her), for the site owner; and
/// with `notify` the site's notifications about her, once each.
pub(super) async fn follow_events(
    tx: mpsc::Sender<Outgoing>,
    owner: i32,
    mut events: tokio::sync::broadcast::Receiver<NotificationEvent>,
    notify: bool,
    reminders: Option<String>,
) {
    use tokio::sync::broadcast::error::RecvError;
    let mut sent = super::notices::Sent::default();
    loop {
        let outgoing = match events.recv().await {
            Ok(NotificationEvent::MeropeStateChanged {
                user_id,
                mood,
                activity,
            }) if user_id == owner => Some(mood_frame(&mood, &activity)),
            Ok(event) if notify => sent.first(&event, owner, || {
                reminders.as_deref().is_some_and(|device| {
                    crate::services::agent::consciousness::native_presence(owner, device).is_some()
                })
            }),
            Ok(_) | Err(RecvError::Lagged(_)) => None,
            Err(RecvError::Closed) => return,
        };
        if let Some(outgoing) = outgoing {
            if tx.send(outgoing).await.is_err() {
                return;
            }
        }
    }
}

/// How she acts on this event, when she still should: a directive while the
/// run is live or being caught up on, and a mood only as it happens.
pub(super) fn acting(
    turn: &Turn,
    sequence: u64,
    event: &AgentProgressEvent,
    live: bool,
) -> Option<Outgoing> {
    let directive = match event {
        AgentProgressEvent::PerformancePlan { performance } => {
            serde_json::to_value(performance).ok()
        }
        AgentProgressEvent::TaskCompleted { response, .. } => response
            .get("performance")
            .filter(|performance| !performance.is_null())
            .cloned(),
        AgentProgressEvent::MeropeStateChanged { mood, activity } if live => {
            return Some(mood_frame(mood, activity));
        }
        _ => None,
    }?;
    Some(frame(
        "perform",
        json!({
            "turnId": turn.turn_id,
            "runId": turn.run_id,
            "sequence": sequence,
            "directive": directive,
        }),
    ))
}

/// The turn's run events after `after_seq`, then live until it ends, then
/// `run.end`. A run already over when caught up on sends its record only:
/// she does not act it again.
async fn follow_run(tx: mpsc::Sender<Outgoing>, turn: Turn, run: Arc<AgentRun>, after_seq: u64) {
    let (_, sent_before, over_before) = run.snapshot().await;
    let envelopes = agent_run_envelopes(run);
    tokio::pin!(envelopes);
    let mut last = after_seq;
    while let Some(envelope) = envelopes.next().await {
        // Sequence 0 is a run_started made up for a run that had none.
        if (envelope.sequence == 0 && after_seq > 0)
            || (envelope.sequence > 0 && envelope.sequence <= after_seq)
        {
            continue;
        }
        let live = envelope.sequence > sent_before;
        let terminal = agent_run_event_is_terminal(&envelope.event);
        let acted = if live || !over_before {
            acting(&turn, envelope.sequence, &envelope.event, live)
        } else {
            None
        };
        let event = serde_json::to_value(&envelope.event).unwrap_or(Value::Null);
        let record = frame(
            "run.event",
            json!({
                "turnId": turn.turn_id,
                "runId": turn.run_id,
                "sequence": envelope.sequence,
                "event": event,
            }),
        );
        last = last.max(envelope.sequence);
        for outgoing in std::iter::once(record).chain(acted) {
            if tx.send(outgoing).await.is_err() {
                return;
            }
        }
        if terminal {
            break;
        }
    }
    let _ = tx
        .send(frame(
            "run.end",
            json!({
                "turnId": turn.turn_id,
                "runId": turn.run_id,
                "lastSequence": last,
            }),
        ))
        .await;
}
