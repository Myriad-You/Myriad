//! Her link: the one WebSocket a child end dials to her host,
//! `GET /api/agent/link` with a device token. Its frames, codes and timings
//! are `core/shared/her_link_contract.json`, which children build against.
//!
//! Here the site is her host and the child is a native app on the site
//! owner's device. A child sends what the person says and whether they are
//! there; the host runs her as it always does and sends the run, her acting
//! and her mood down. Nothing she is — persona, memory, mood, decisions,
//! model keys — goes to the child, and no frame or error carries a secret.
//! Runs start for the site owner through the same entry and gate as every
//! other channel, so what a turn may do is the owner's granted permissions
//! as they stand at that moment.
//!
//! One link per device: a new connection replaces the old one. Removing the
//! device, or the site getting another owner, closes it.
//!
//! What she says unprompted goes to the app when that is where the person
//! is using her ([`say`]); see `merope::ingest` and `merope::reach`.
//!
//! Her body on the app ([`body`]): a child that says it takes `playback`
//! gets her director's refinements as the reply is being said, and reports
//! how far saying it got; one that takes `touch` sends contact with her
//! figure up, and she answers it there. One that takes `wardrobe` wears its
//! own set of her wardrobe ([`outfit`]).
//!
//! Her senses on the app ([`senses`]): what a child reports seeing and
//! hearing for her, as far as it said it senses it, is what she senses of
//! the person while the app is where they are using her.
//!
//! Her experience on the app ([`experience`]): Work a child that takes
//! `experience` runs starts from her Work memories, asked for over the
//! link, and what it did comes back up to become part of her.
//!
//! Her life on the app beside the chat: a child that takes `conversations`
//! is shown her recent chats with the owner ([`conversations`]); one that
//! takes `notify` is told the site's notifications about her ([`notices`]);
//! one that takes `proposals` shows her Work proposals as cards the owner
//! can answer there ([`proposals`]).
//!
//! What the app's senses saw for her while she lives here ([`moment`]): a
//! child that takes `moments` tells another agent's session, the owner's
//! conversation with another AI, and its own reading of what they are
//! doing, and each reaches her as her own event, said in person or let go.
//! What she makes of them is kept on her nodes here; a child that takes
//! `nodes` shows them, and the owner can make her forget one there ([`nodes`]).
//!
//! Her host asking the app to act ([`act`]): a child that takes `act` (the
//! owner switched it on there) is asked to run one Work task of hers, a
//! proposal for that Mac accepted on the site or by her; it runs there under
//! the Mac's own grants, and comes back as its result and her experience.

mod act;
mod body;
pub(crate) mod calls;
mod calls_pending;
mod calls_store;
mod connection;
mod contract;
mod conversations;
mod ended;
pub(crate) mod counts;
mod experience;
mod held_up;
mod moment;
mod moment_repeats;
mod name_readings;
mod nodes;
mod notices;
mod now;
mod outfit;
mod pick;
mod proposals;
mod reading;
mod say;
mod senses;
mod turns;
mod vectors;
pub(crate) mod versions;

#[cfg(test)]
pub(crate) use reading::held;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use tokio::sync::{mpsc, oneshot};

pub(crate) use act::{
    cancel_for_proposal, mac_for_work, macs, request as act_request,
    request_accepting as act_request_accepting, sweep as sweep_acts,
};
pub(crate) use body::perform_say;
pub(crate) use connection::serve;
pub(crate) use contract::Close;
pub(crate) use conversations::{
    heard_change as conversations_changed, heard_nothing_for_a_while as conversations_unheard,
};
pub(crate) use pick::ranked as ranked_devices;
pub(crate) use say::{Say, SayKind, can_say, say};

/// The largest frame a child may send.
pub(crate) fn max_frame_bytes() -> usize {
    contract::CONTRACT.limits.max_frame_bytes
}

struct Open {
    id: u64,
    owner: i32,
    close: oneshot::Sender<Close>,
    /// Where her `say` frames go, once the child said it takes them.
    says: Option<mpsc::Sender<connection::Outgoing>>,
    /// The child takes `perform` refinements of what it is saying.
    playback: bool,
    /// Where `experience.taken` goes, once the child said it sends `experience`.
    experience: Option<mpsc::Sender<connection::Outgoing>>,
    /// Where `act.request` goes, and the device's name, once the child said
    /// it takes `act`.
    acts: Option<(mpsc::Sender<connection::Outgoing>, String)>,
    /// The device she lives on dialled in as her host (H3e-7): where it is
    /// told she is frozen there or thawed, and the move it was last told of.
    host: Option<(mpsc::Sender<connection::Outgoing>, Option<String>)>,
    /// Where her log's frames for this device go, once its welcome said
    /// sync on.
    log: Option<mpsc::Sender<connection::Outgoing>>,
    /// It keeps her log (`relay::keeps_log`): frames for her log's sides
    /// go to it, not only those for every device.
    keeps_log: bool,
    /// What it can be asked to do and was told it is granted, once the
    /// child listed `calls`.
    calls: Option<CallsLink>,
}

/// A link that takes her calls (`calls`).
struct CallsLink {
    sender: mpsc::Sender<connection::Outgoing>,
    /// The device's name, as the owner named it.
    name: String,
    /// What its `call.offer` said it can do; `None` before it said.
    offered: Option<Vec<calls::Action>>,
    /// Counts each working out of what it is granted: only the one started
    /// last is told, so an older reading of the owner's approval never
    /// overwrites a newer one.
    turn: u64,
    /// What it was last told it is granted.
    told: Option<Vec<calls::Action>>,
    /// What may be asked of it now: what it was told, less what the owner is
    /// taking back. `None` until it was told, or when telling it failed:
    /// nothing is asked of it then.
    granted: Option<Vec<calls::Action>>,
}

/// The open link of each device, by device id.
static OPEN: LazyLock<Mutex<HashMap<String, Open>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Registers a new link for the device, closing the one it had.
fn open(device_id: &str, owner: i32) -> (u64, oneshot::Receiver<Close>) {
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (close, closed) = oneshot::channel();
    if let Ok(mut open) = OPEN.lock() {
        let link = Open {
            id,
            owner,
            close,
            says: None,
            playback: false,
            experience: None,
            acts: None,
            host: None,
            log: None,
            keeps_log: false,
            calls: None,
        };
        if let Some(previous) = open.insert(device_id.to_string(), link) {
            let _ = previous.close.send(Close::Replaced);
        }
    }
    (id, closed)
}

/// A link of the device, as one that just opened: hears why it closes.
#[cfg(test)]
pub(crate) fn opened(device_id: &str, owner: i32) -> oneshot::Receiver<Close> {
    open(device_id, owner).1
}

/// The link `id` takes `say` frames, sent through `sender`, and with
/// `playback` the refinements of how she acts them.
fn takes_say(device_id: &str, id: u64, sender: mpsc::Sender<connection::Outgoing>, playback: bool) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.says = Some(sender);
            link.playback = playback;
        }
    }
}

/// Whether the link `id` is still the device's: not taken over, not closed.
fn is_link(device_id: &str, id: u64) -> bool {
    OPEN.lock()
        .is_ok_and(|open| open.get(device_id).is_some_and(|link| link.id == id))
}

/// The link `id` cannot read `say` (it told `link.dropped`): her lines are
/// not sent to it again while it lasts.
fn stops_say(device_id: &str, id: u64) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.says = None;
        }
    }
}

/// The link `id` sends `experience`: what is written of it is answered
/// through `sender`, whichever link carried it.
fn takes_experience(device_id: &str, id: u64, sender: mpsc::Sender<connection::Outgoing>) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.experience = Some(sender);
        }
    }
}

/// The link `id` takes `act.request`, sent through `sender`; `name` is the
/// device as the owner named it.
fn takes_acts(device_id: &str, id: u64, sender: mpsc::Sender<connection::Outgoing>, name: String) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.acts = Some((sender, name));
        }
    }
}

/// The link `id` is the device she lives on, as her host: lease changes are
/// told through `sender`; `frozen` is the move it was told it is frozen for.
fn takes_host(
    device_id: &str,
    id: u64,
    sender: mpsc::Sender<connection::Outgoing>,
    frozen: Option<String>,
) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.host = Some((sender, frozen));
        }
    }
}

/// The link `id` takes her calls (it listed `calls`), sent through `sender`.
fn takes_calls(device_id: &str, id: u64, sender: mpsc::Sender<connection::Outgoing>, name: String) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.calls = Some(CallsLink {
                sender,
                name,
                offered: None,
                turn: 0,
                told: None,
                granted: None,
            });
        }
    }
}

/// The child on link `id` said what it can be asked to do: the turn of the
/// working out of what it is granted that follows.
fn calls_offered(device_id: &str, id: u64, offered: Vec<calls::Action>) -> Option<u64> {
    let mut open = OPEN.lock().ok()?;
    let calls = open
        .get_mut(device_id)
        .filter(|link| link.id == id)?
        .calls
        .as_mut()?;
    calls.offered = Some(offered);
    calls.turn += 1;
    Some(calls.turn)
}

/// What the owner's device is granted is to be worked out again: its link,
/// the turn, and what it offered there; `None` when it is not linked or has
/// not offered anything yet.
fn calls_regrant(owner: i32, device_id: &str) -> Option<(u64, u64, Vec<calls::Action>)> {
    let mut open = OPEN.lock().ok()?;
    let link = open.get_mut(device_id).filter(|link| link.owner == owner)?;
    let id = link.id;
    let calls = link.calls.as_mut()?;
    let offered = calls.offered.clone()?;
    calls.turn += 1;
    Some((id, calls.turn, offered))
}

/// What turn `turn` worked out link `id` is granted: told it when it is the
/// latest turn and it is not what the link was last told. Sent while the
/// registry is held, so what goes out is in the order it was decided, and
/// ahead of any ask that relies on it.
fn grant_calls(device_id: &str, id: u64, turn: u64, granted: Vec<calls::Action>) {
    let Ok(mut open) = OPEN.lock() else {
        return;
    };
    let Some(calls) = open
        .get_mut(device_id)
        .filter(|link| link.id == id)
        .and_then(|link| link.calls.as_mut())
        .filter(|calls| calls.turn == turn)
    else {
        return;
    };
    if calls.told.as_ref() == Some(&granted) && calls.granted.as_ref() == Some(&granted) {
        return;
    }
    match calls.sender.try_send(calls::granted_frame(&granted)) {
        Ok(()) => {
            // Then what changes for the calls waiting on it.
            calls_pending::regranted(device_id, id, &granted, &calls.sender);
            calls.told = Some(granted.clone());
            calls.granted = Some(granted);
        }
        // Not told: nothing is asked of it until it is.
        Err(error) => {
            calls.granted = None;
            tracing::warn!(%error, device = %device_id, "[link] what it is granted could not be told; nothing is asked of it until it is");
        }
    }
}

/// The owner is taking `group` back for their device: from now on nothing
/// of it is asked there, before the decision is even written; the device
/// is told once it is. A turn worked out before this, from what was
/// approved then, is no longer the latest: it never puts the group back.
/// Its looks already sent end, linked or not (`calls_pending::withdrawn`).
fn withhold_calls(owner: i32, device_id: &str, group: &str) {
    let Ok(mut open) = OPEN.lock() else {
        return;
    };
    calls_pending::withdrawn(owner, device_id, group);
    if let Some(calls) = open
        .get_mut(device_id)
        .filter(|link| link.owner == owner)
        .and_then(|link| link.calls.as_mut())
    {
        calls.turn += 1;
        if let Some(granted) = calls.granted.as_mut() {
            granted.retain(|action| {
                myriad_her_link::call_spec(&action.name).is_none_or(|spec| spec.group != group)
            });
        }
    }
}

/// Sends her call `call_id` of `action` on the owner's device's link, when
/// it was told it is granted the action; marked sent on that link under the
/// same lock. The code it fails with otherwise: `call_unavailable` (not
/// linked, or not told yet), `call_not_granted`.
fn send_call(
    owner: i32,
    device_id: &str,
    call_id: &str,
    action: &str,
    ask: connection::Outgoing,
) -> Result<(), &'static str> {
    let open = OPEN.lock().map_err(|_| "internal_error")?;
    let link = open
        .get(device_id)
        .filter(|link| link.owner == owner)
        .ok_or("call_unavailable")?;
    let calls = link.calls.as_ref().ok_or("call_unavailable")?;
    let granted = calls.granted.as_ref().ok_or("call_unavailable")?;
    if !granted.iter().any(|granted| granted.name == action) {
        return Err("call_not_granted");
    }
    calls.sender.try_send(ask).map_err(|_| "call_unavailable")?;
    calls_pending::sent(call_id, link.id);
    Ok(())
}

/// A frame of her calls to the device's link, if it takes them.
fn send_calls_frame(device_id: &str, outgoing: connection::Outgoing) {
    if let Ok(open) = OPEN.lock()
        && let Some(calls) = open.get(device_id).and_then(|link| link.calls.as_ref())
    {
        let _ = calls.sender.try_send(outgoing);
    }
}

/// What link `link` of the device may be asked now, for `f`, the registry
/// held meanwhile: what it was told it is granted, less what the owner is
/// taking back; `None` when it is not the device's link any more. A seen
/// action's result is kept only while it is granted (contract `calls.seen`).
fn granted_on<T>(device_id: &str, link: u64, f: impl FnOnce(Option<&[calls::Action]>) -> T) -> T {
    let Ok(open) = OPEN.lock() else {
        return f(Some(&[]));
    };
    f(open
        .get(device_id)
        .filter(|open| open.id == link)
        .map(|open| {
            open.calls
                .as_ref()
                .and_then(|calls| calls.granted.as_deref())
                .unwrap_or_default()
        }))
}

/// The owner's devices whose link was told it is granted `action` now.
pub(crate) fn granted_devices(owner: i32, action: &str) -> Vec<String> {
    granted_named(owner, action)
        .into_iter()
        .map(|(device, _)| device)
        .collect()
}

/// The owner's devices granted `action` now, each with its name.
fn granted_named(owner: i32, action: &str) -> Vec<(String, String)> {
    OPEN.lock()
        .map(|open| {
            open.iter()
                .filter(|(_, link)| link.owner == owner)
                .filter_map(|(device, link)| {
                    let calls = link.calls.as_ref()?;
                    calls
                        .granted
                        .as_ref()
                        .is_some_and(|granted| granted.iter().any(|one| one.name == action))
                        .then(|| (device.clone(), calls.name.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The link `id` syncs her log: what the relay sends this device goes
/// through `sender`; only where her mind is, when it keeps no log.
fn takes_log(
    device_id: &str,
    id: u64,
    sender: mpsc::Sender<connection::Outgoing>,
    keeps_log: bool,
) {
    if let Ok(mut open) = OPEN.lock() {
        if let Some(link) = open.get_mut(device_id).filter(|link| link.id == id) {
            link.log = Some(sender);
            link.keeps_log = keeps_log;
        }
    }
}

/// Which of the owner's links that sync her a frame of the sync families
/// goes to: the sides of her log (the ends that keep it), or every device
/// (where her mind is, `lease.epoch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    Sides,
    Everyone,
}

impl Reach {
    /// The lease family's frames are every device's: each shows where she
    /// is from them. The rest go to the sides of her log.
    fn of(t: &str) -> Self {
        if t.starts_with("lease.") {
            Self::Everyone
        } else {
            Self::Sides
        }
    }
}

/// A frame of her log to one of the owner's devices, if its link syncs now.
fn send_log(owner: i32, device_id: &str, outgoing: connection::Outgoing) {
    let sender = OPEN.lock().ok().and_then(|open| {
        open.get(device_id)
            .filter(|link| link.owner == owner)
            .and_then(|link| link.log.clone())
    });
    if let Some(sender) = sender {
        let _ = sender.try_send(outgoing);
    }
}

/// A frame of her log to each of the owner's other devices whose link syncs
/// now and that `reach` names.
fn send_log_all(owner: i32, except: &str, reach: Reach, outgoing: connection::Outgoing) {
    let senders: Vec<mpsc::Sender<connection::Outgoing>> = OPEN
        .lock()
        .map(|open| {
            open.iter()
                .filter(|(device, link)| link.owner == owner && device.as_str() != except)
                .filter(|(_, link)| reach == Reach::Everyone || link.keeps_log)
                .filter_map(|(_, link)| link.log.clone())
                .collect()
        })
        .unwrap_or_default();
    for sender in senders {
        let _ = sender.try_send(outgoing.clone());
    }
}

/// A frame of her log to every link of `owner` that syncs her now, sent
/// by the server itself rather than as an answer on a link (her mind taken
/// back from a holder that never caught up: `her_log::stuck`).
pub(crate) fn tell_log_links(owner: i32, t: &'static str, body: serde_json::Value) {
    send_log_all(owner, "", Reach::of(t), connection::frame(t, body));
}

/// Where she lives changed: each child is told she is not here (frozen or
/// moved) and reconnects to the refusal; the device she lives on is told on
/// its own link that she is frozen there for a move, or thawed, and a device
/// that is not her host any more is told she moved (H3e-7).
pub(crate) fn lease_changed(lease: &crate::services::persona_sync::lease::Lease) {
    use crate::services::persona_sync::lease::Where;
    let place = lease.place();
    let mut closing: Vec<(Open, Close)> = Vec::new();
    if let Ok(mut open) = OPEN.lock() {
        let devices: Vec<String> = open.keys().cloned().collect();
        for device in devices {
            let Some(link) = open.get_mut(&device) else {
                continue;
            };
            if let Some((sender, told)) = link.host.as_mut() {
                if !lease.lives_on(&device) {
                    let _ = sender.try_send(connection::Outgoing::latest(
                        "host.moved",
                        serde_json::json!({ "epoch": lease.epoch, "holder": lease.holder }),
                    ));
                    if let Some(link) = open.remove(&device) {
                        closing.push((link, Close::HostMoved));
                    }
                    continue;
                }
                let frozen_for = lease
                    .moving
                    .as_ref()
                    .filter(|moving| lease.frozen && moving.from == device);
                match frozen_for {
                    Some(moving) if told.as_deref() != Some(moving.id.as_str()) => {
                        let _ = sender.try_send(connection::Outgoing::latest(
                            "host.freeze",
                            connection::freeze_body(moving),
                        ));
                        *told = Some(moving.id.clone());
                    }
                    Some(_) => {}
                    None => {
                        if let Some(id) = told.take() {
                            let _ = sender.try_send(connection::Outgoing::latest(
                                "host.thaw",
                                serde_json::json!({ "moveId": id }),
                            ));
                        }
                    }
                }
                continue;
            }
            let why = match place {
                // Her mind on another core: her links stay open.
                Where::Here | Where::MindOn(_) => continue,
                // No end has her: every child is told, and reconnects to the refusal.
                Where::Moving => Close::HostFrozen,
                Where::Elsewhere(_) | Where::Vacant | Where::MovedOut => Close::HostMoved,
            };
            if let Some(link) = open.remove(&device) {
                closing.push((link, why));
            }
        }
    }
    for (link, why) in closing {
        let _ = link.close.send(why);
    }
}

/// The owner's devices whose links take `act` now: (device id, name, sender).
fn act_links(owner: i32) -> Vec<(String, String, mpsc::Sender<connection::Outgoing>)> {
    OPEN.lock()
        .map(|open| {
            open.iter()
                .filter(|(_, link)| link.owner == owner)
                .filter_map(|(device, link)| {
                    link.acts
                        .as_ref()
                        .map(|(sender, name)| (device.clone(), name.clone(), sender.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Where the owner's device is told an experience was written, when its
/// link is open and sends them.
fn experience_sender(owner: i32, device_id: &str) -> Option<mpsc::Sender<connection::Outgoing>> {
    OPEN.lock().ok().and_then(|open| {
        open.get(device_id)
            .filter(|link| link.owner == owner)
            .and_then(|link| link.experience.clone())
    })
}

/// Where the owner's device takes `say` frames, when its link is open and does.
fn say_sender(owner: i32, device_id: &str) -> Option<mpsc::Sender<connection::Outgoing>> {
    OPEN.lock().ok().and_then(|open| {
        open.get(device_id)
            .filter(|link| link.owner == owner)
            .and_then(|link| link.says.clone())
    })
}

/// Where the owner's device takes refinements of her `say` lines, when its
/// link is open and does.
fn playback_sender(owner: i32, device_id: &str) -> Option<mpsc::Sender<connection::Outgoing>> {
    OPEN.lock().ok().and_then(|open| {
        open.get(device_id)
            .filter(|link| link.owner == owner && link.playback)
            .and_then(|link| link.says.clone())
    })
}

/// The device has a link open now: what the owner's device list shows as
/// connected.
pub(crate) fn is_open(device_id: &str) -> bool {
    OPEN.lock()
        .map(|open| open.contains_key(device_id))
        .unwrap_or(false)
}

/// Forgets the link `id` when it is still the device's.
fn forget(device_id: &str, id: u64) {
    if let Ok(mut open) = OPEN.lock() {
        if open.get(device_id).is_some_and(|open| open.id == id) {
            open.remove(device_id);
        }
    }
}

/// Closes the device's link, if it has one open, saying why. A device that
/// is not one any more keeps nothing waiting for it.
pub(crate) fn disconnect(device_id: &str, why: Close) {
    let gone = matches!(why, Close::Revoked | Close::OwnerChanged);
    if gone {
        say::forget_device(device_id);
        act::forget_device(device_id);
    }
    let open = OPEN.lock().ok().and_then(|mut open| {
        // Her calls to it end as its link goes, under the same lock: none is
        // sent to it after.
        if gone {
            calls_pending::forget_device(device_id);
        }
        open.remove(device_id)
    });
    if let Some(open) = open {
        let _ = open.close.send(why);
    }
}

/// The owner turned syncing her on or off: the link of each of their
/// `devices` is closed with `unavailable` and says hello again, its welcome
/// telling it which (a link learns sync only in its welcome).
pub(crate) fn sync_changed(devices: &[String]) {
    for device in devices {
        disconnect(device, Close::Unavailable);
    }
}

/// Closes every open link: the host is stopping.
pub(crate) fn disconnect_all(why: Close) {
    let open: Vec<Open> = OPEN
        .lock()
        .map(|mut open| open.drain().map(|(_, open)| open).collect())
        .unwrap_or_default();
    for open in open {
        let _ = open.close.send(why);
    }
}
