//! QQ Gateway worker: C2C private chat and allowlisted groups.
//!
//! Unified-platform auth and Gateway loop follow EasyBot's QQ adapter:
//! `POST /app/getAppAccessToken`, `Authorization: QQBot <token>`,
//! `GET /gateway/bot`, Hello / Identify / Heartbeat.
//! Close-code permanence follows the official Node SDK table.
//! Pairing codes bind C2C openid onto `user_identities`. Paired text starts Work.
//! Group lines go to the shared group mind, and replies go back to the group.
//! `GROUP_AT_MESSAGE_CREATE` arrives when a member @s the bot;
//! `GROUP_MESSAGE_CREATE` carries every line, and only comes to a bot that was
//! given QQ's "receive all messages" mode.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use myriad_agent_rules::channel::{
    ConnectFailureKind, GROUP_AND_C2C_EVENT, GroupImage, ImageFetch, InboundC2cText, QQ_TEXT_LIMIT,
    WorkerIntent, classify_gateway_close, parse_access_token_response, parse_gateway_url_response,
    split_channel_text, worker_intent,
};
use myriad_error::redact_secrets;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{RwLock, watch};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::GLOBAL_DYNAMIC_CONFIG;
use crate::config::DynamicConfig;
use crate::services::bot_supervisor::{BotWorker, SessionResult, SupervisorPhase, supervise};
use crate::services::channel_group::{self, GroupLine};
use crate::services::channel_platform::ChannelPlatform;
use crate::services::http_client;

const AUTH_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const API_BASE: &str = "https://api.bot.qq.com";
const TOKEN_MARGIN: Duration = Duration::from_secs(60);
const TOKEN_REFRESH: Duration = Duration::from_secs(3500);
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// `connect_async` has no built-in deadline; without one a dead path stays
/// `connecting` forever (HTTP may still work via env proxy while WSS does not).
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Identify succeeded but READY never arrived — treat as transient and reconnect.
const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// A member @s the bot.
const GROUP_AT_MESSAGE_CREATE: &str = "GROUP_AT_MESSAGE_CREATE";
/// Any line in the group, whoever it speaks to ("receive all messages" mode).
/// QQ does not say whether a line that @s the bot then comes as both events, nor
/// whether they would share an id; if they do, the group mind takes it once.
const GROUP_MESSAGE_CREATE: &str = "GROUP_MESSAGE_CREATE";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QqBotPhase {
    Offline,
    Connecting,
    Online,
    Rejected,
    Reconnecting,
}

#[derive(Debug, Clone, Serialize)]
pub struct QqBotStatus {
    pub phase: QqBotPhase,
    pub enabled: bool,
    pub has_app_id: bool,
    pub has_secret: bool,
    pub app_id: Option<String>,
    pub last_inbound_at: Option<String>,
}

static SNAPSHOT: OnceLock<RwLock<QqBotStatus>> = OnceLock::new();

fn snapshot() -> &'static RwLock<QqBotStatus> {
    SNAPSHOT.get_or_init(|| {
        RwLock::new(QqBotStatus {
            phase: QqBotPhase::Offline,
            enabled: false,
            has_app_id: false,
            has_secret: false,
            app_id: None,
            last_inbound_at: None,
        })
    })
}

async fn publish_status(phase: QqBotPhase, fingerprint: &CredentialFingerprint) {
    let mut snap = snapshot().write().await;
    snap.phase = phase;
    snap.enabled = fingerprint.enabled;
    snap.has_app_id = !fingerprint.app_id.is_empty();
    snap.has_secret = fingerprint.has_secret;
    snap.app_id = if fingerprint.app_id.is_empty() {
        None
    } else {
        Some(fingerprint.app_id.clone())
    };
    if !fingerprint.enabled || fingerprint.app_id.is_empty() || !fingerprint.has_secret {
        snap.last_inbound_at = None;
    }
}

async fn publish_phase(phase: QqBotPhase) {
    snapshot().write().await.phase = phase;
}

async fn mark_inbound() {
    snapshot().write().await.last_inbound_at = Some(crate::clock::now().to_rfc3339());
}

pub async fn current_status() -> QqBotStatus {
    snapshot().read().await.clone()
}

/// Probe saved AppID / AppSecret against the token and Gateway URL endpoints.
/// Does not open a WebSocket. Secrets never appear in the returned error.
pub async fn test_saved_credentials() -> Result<(), ConnectFailureKind> {
    let fingerprint = {
        let config = GLOBAL_DYNAMIC_CONFIG.read().await;
        CredentialFingerprint::from_config(&config)
    };
    let secret = fingerprint
        .secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or(ConnectFailureKind::Permanent)?;
    if fingerprint.app_id.is_empty() {
        return Err(ConnectFailureKind::Permanent);
    }
    let token = fetch_access_token(&fingerprint.app_id, secret).await?;
    fetch_gateway_url(token.auth_header())
        .await
        .map(|_| ())
        .map_err(|err| match err {
            FetchGatewayError::TokenInvalid => ConnectFailureKind::Permanent,
            FetchGatewayError::Failure(kind) => kind,
        })
}

#[derive(Clone, PartialEq, Eq)]
struct CredentialFingerprint {
    enabled: bool,
    app_id: String,
    has_secret: bool,
    secret: Option<String>,
}

impl CredentialFingerprint {
    fn from_config(config: &DynamicConfig) -> Self {
        let app_id = config.qq_bot_app_id.trim().to_string();
        let secret = config
            .qq_bot_app_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Self {
            enabled: config.qq_bot_enabled,
            has_secret: secret.is_some(),
            app_id,
            secret,
        }
    }

    fn intent(&self) -> WorkerIntent {
        worker_intent(self.enabled, &self.app_id, self.has_secret)
    }
}

struct AccessToken {
    header: String,
    expires_at: Instant,
}

impl AccessToken {
    fn auth_header(&self) -> &str {
        &self.header
    }

    fn needs_refresh(&self) -> bool {
        Instant::now() + TOKEN_MARGIN >= self.expires_at
    }
}

/// Owned by the persona supervisor; dropping this future stops channel admission.
pub(crate) async fn run_worker() {
    supervise::<QqWorker>().await;
}

struct QqWorker;

impl BotWorker for QqWorker {
    const NAME: &'static str = "QQ bot Gateway";
    type Fingerprint = CredentialFingerprint;
    type Resume = ();

    fn fingerprint(config: &DynamicConfig) -> CredentialFingerprint {
        CredentialFingerprint::from_config(config)
    }

    fn intent(fingerprint: &CredentialFingerprint) -> WorkerIntent {
        fingerprint.intent()
    }

    async fn publish(phase: SupervisorPhase, fingerprint: &CredentialFingerprint) {
        let phase = match phase {
            SupervisorPhase::Offline => QqBotPhase::Offline,
            SupervisorPhase::Rejected => QqBotPhase::Rejected,
            SupervisorPhase::Connecting => QqBotPhase::Connecting,
            SupervisorPhase::Reconnecting => QqBotPhase::Reconnecting,
        };
        publish_status(phase, fingerprint).await;
    }

    async fn run_session(
        fingerprint: &CredentialFingerprint,
        _resume: Option<()>,
        cancel: watch::Receiver<bool>,
    ) -> SessionResult<()> {
        run_gateway(fingerprint, cancel)
            .await
            .map(|()| None)
            .map_err(|kind| (kind, None))
    }
}

async fn run_gateway(
    fingerprint: &CredentialFingerprint,
    mut cancel: watch::Receiver<bool>,
) -> Result<(), ConnectFailureKind> {
    let secret = fingerprint
        .secret
        .as_deref()
        .ok_or(ConnectFailureKind::Permanent)?;
    let mut token = fetch_access_token(&fingerprint.app_id, secret).await?;
    let mut refreshed_once = false;
    let gw_url = loop {
        match fetch_gateway_url(token.auth_header()).await {
            Ok(url) => break url,
            Err(FetchGatewayError::TokenInvalid) if !refreshed_once => {
                token = fetch_access_token(&fingerprint.app_id, secret).await?;
                refreshed_once = true;
            }
            Err(FetchGatewayError::TokenInvalid) => return Err(ConnectFailureKind::Permanent),
            Err(FetchGatewayError::Failure(kind)) => return Err(kind),
        }
    };

    gateway_session(fingerprint, token, &gw_url, &mut cancel).await
}

async fn gateway_session(
    fingerprint: &CredentialFingerprint,
    mut token: AccessToken,
    gw_url: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), ConnectFailureKind> {
    info!(gateway = %gw_url, "QQ Gateway connecting");
    let (ws, _) = tokio::select! {
        _ = cancel.changed() => return Ok(()),
        result = tokio::time::timeout(WS_CONNECT_TIMEOUT, tokio_tungstenite::connect_async_with_config(gw_url, Some(
                tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(crate::services::bot_ingress::MAX_GATEWAY_MESSAGE_BYTES))
                    .max_frame_size(Some(crate::services::bot_ingress::MAX_GATEWAY_MESSAGE_BYTES)),
            ), false)) => {
            match result {
                Ok(Ok(stream)) => stream,
                Ok(Err(err)) => {
                    log_transport("QQ Gateway connect failed", &err);
                    return Err(ConnectFailureKind::Transient);
                }
                Err(_) => {
                    warn!(
                        gateway = %gw_url,
                        timeout_secs = WS_CONNECT_TIMEOUT.as_secs(),
                        "QQ Gateway connect timed out"
                    );
                    return Err(ConnectFailureKind::Transient);
                }
            }
        }
    };
    let (mut write, mut read) = ws.split();

    let Some(hello) = wait_hello(&mut read, cancel).await? else {
        let _ = write.close().await;
        return Ok(());
    };
    let hb_interval = Duration::from_millis((hello.heartbeat_interval as f64 * 0.75) as u64);
    let identify = serde_json::json!({
        "op": 2,
        "d": {
            "token": token.auth_header(),
            "intents": GROUP_AND_C2C_EVENT,
            "shard": [0, 1],
        }
    });
    write
        .send(Message::Text(identify.to_string().into()))
        .await
        .map_err(|err| {
            log_transport("QQ Identify send failed", &err);
            ConnectFailureKind::Transient
        })?;

    let mut seq: u64 = 0;
    if !wait_ready(&mut read, &mut seq, token.auth_header(), cancel).await? {
        let _ = write.close().await;
        return Ok(());
    }
    publish_phase(QqBotPhase::Online).await;
    info!("QQ Gateway online");

    let mut hb_timer = tokio::time::interval(hb_interval.max(Duration::from_millis(1)));
    hb_timer.tick().await;
    let mut token_timer = tokio::time::interval(TOKEN_REFRESH);
    token_timer.tick().await;

    loop {
        tokio::select! {
            _ = cancel.changed() => {
                let _ = write.close().await;
                return Ok(());
            }
            _ = hb_timer.tick() => {
                let hb = serde_json::json!({"op": 1, "d": seq});
                if write.send(Message::Text(hb.to_string().into())).await.is_err() {
                    return Err(ConnectFailureKind::Transient);
                }
            }
            _ = token_timer.tick() => {
                if token.needs_refresh() {
                    match fetch_access_token(&fingerprint.app_id, fingerprint.secret.as_deref().unwrap_or(""))
                        .await
                    {
                        Ok(next) => token = next,
                        Err(ConnectFailureKind::Permanent) => return Err(ConnectFailureKind::Permanent),
                        Err(_) => warn!("QQ token refresh failed; will retry"),
                    }
                }
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(kind) = handle_payload(&text, &mut seq, token.auth_header()).await {
                            return Err(kind);
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1000);
                        return Err(classify_gateway_close(code));
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        log_transport("QQ Gateway stream error", &err);
                        return Err(ConnectFailureKind::Transient);
                    }
                    None => return Err(ConnectFailureKind::Transient),
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct HelloData {
    heartbeat_interval: u64,
}

#[derive(Deserialize)]
struct GatewayPayload {
    op: u8,
    #[serde(default)]
    d: Option<Value>,
    #[serde(default)]
    s: Option<u64>,
    #[serde(default)]
    t: Option<String>,
}

async fn wait_hello<S>(
    read: &mut S,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<HelloData>, ConnectFailureKind>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = cancel.changed() => return Ok(None),
            _ = &mut deadline => {
                warn!("QQ Gateway Hello timed out");
                return Err(ConnectFailureKind::Transient);
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        let payload: GatewayPayload = match serde_json::from_str(&text) {
                            Ok(p) => p,
                            Err(_) => continue,
                        };
                        if payload.op == 10 {
                            if let Some(d) = payload.d {
                                if let Ok(hello) = serde_json::from_value::<HelloData>(d) {
                                    return Ok(Some(hello));
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1000);
                        return Err(classify_gateway_close(code));
                    }
                    Some(Err(_)) | None => return Err(ConnectFailureKind::Transient),
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

/// After Identify, wait for READY before marking Online. Dropping this deadline left
/// the worker stuck on `connecting` when the socket was half-alive.
async fn wait_ready<S>(
    read: &mut S,
    seq: &mut u64,
    auth_header: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, ConnectFailureKind>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let deadline = tokio::time::sleep(READY_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = cancel.changed() => return Ok(false),
            _ = &mut deadline => {
                warn!(
                    timeout_secs = READY_TIMEOUT.as_secs(),
                    "QQ Gateway READY timed out after Identify"
                );
                return Err(ConnectFailureKind::Transient);
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        if payload_is_ready(&text, seq) {
                            return Ok(true);
                        }
                        if let Some(kind) = handle_payload(&text, seq, auth_header).await {
                            return Err(kind);
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.map(|f| u16::from(f.code)).unwrap_or(1000);
                        return Err(classify_gateway_close(code));
                    }
                    Some(Err(err)) => {
                        log_transport("QQ Gateway stream error while waiting for READY", &err);
                        return Err(ConnectFailureKind::Transient);
                    }
                    None => return Err(ConnectFailureKind::Transient),
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

fn payload_is_ready(text: &str, seq: &mut u64) -> bool {
    let Ok(payload) = serde_json::from_str::<GatewayPayload>(text) else {
        return false;
    };
    if let Some(s) = payload.s {
        *seq = s;
    }
    payload.op == 0 && payload.t.as_deref() == Some("READY")
}

async fn handle_payload(
    text: &str,
    seq: &mut u64,
    auth_header: &str,
) -> Option<ConnectFailureKind> {
    if text.len() > crate::services::bot_ingress::MAX_GATEWAY_MESSAGE_BYTES {
        warn!("Bot Gateway payload too large; reconnecting before accepting sequence");
        return Some(ConnectFailureKind::Transient);
    }
    let payload: GatewayPayload = serde_json::from_str(text).ok()?;
    let is_c2c = payload.op == 0 && payload.t.as_deref() == Some("C2C_MESSAGE_CREATE");
    let group_line = match payload.t.as_deref() {
        Some(event) if payload.op == 0 => inbound_group_from_dispatch(event, payload.d.as_ref()),
        _ => None,
    };
    let group_ok = match &group_line {
        Some(line) => qq_group_accepts(&line.chat).await,
        None => false,
    };
    if let (Some(line), false) = (&group_line, group_ok) {
        // Whether the open platform shows a group's openid is not up to us;
        // this line lets the owner find the id to put on the allowlist. Only
        // for a line that speaks to her: a whole group's talk would flood it.
        if line.addressed {
            info!(
                group_openid = %line.chat,
                "QQ group message dropped: groups are off or this group is not on the allowlist"
            );
        }
    }
    let ingress = if is_c2c || group_ok {
        match crate::services::bot_ingress::try_acquire(
            crate::services::bot_ingress::Channel::Qq,
            payload
                .d
                .as_ref()
                .map_or(0, crate::services::bot_ingress::json_bytes)
                .saturating_mul(2)
                .saturating_add(auth_header.len()),
        ) {
            Some(permit) => Some(permit),
            // The group's own talk is not worth dropping the connection for:
            // she misses a line, as one does in a busy group.
            None if group_line.as_ref().is_some_and(|line| !line.addressed) => {
                warn!("QQ ingress busy; a group line that did not call her was dropped");
                None
            }
            None => {
                // QQ replay is upstream-controlled. Reject visibly and reconnect;
                // do not report the rejected event as the last handled sequence.
                warn!("QQ ingress busy; event rejected and Gateway reconnect required");
                return Some(ConnectFailureKind::Transient);
            }
        }
    } else {
        None
    };
    if let Some(s) = payload.s {
        *seq = s;
    }
    match payload.op {
        0 => {
            // READY is handled by wait_ready before the event loop starts.
            if is_c2c {
                if let Some(event) = inbound_c2c_from_dispatch(payload.d.as_ref()) {
                    let auth = auth_header.to_string();
                    tokio::spawn(async move {
                        let _permit = ingress;
                        mark_inbound().await;
                        crate::services::qq_pairing::handle_inbound_c2c(event, &auth).await;
                    });
                }
            } else if let (Some(line), Some(permit)) = (group_line, ingress) {
                tokio::spawn(async move {
                    mark_inbound().await;
                    hear_group_line(line, permit).await;
                });
            }
            None
        }
        7 => Some(ConnectFailureKind::Transient),
        9 => Some(ConnectFailureKind::Transient),
        11 => None,
        _ => None,
    }
}

/// A group line: kept in mind; answered when it speaks to her, and otherwise
/// read with the rest of the talk (see `channel_group::notice`). The ingress
/// permit is held only while she answers a line that speaks to her.
async fn hear_group_line<P>(line: GroupLine, permit: P) {
    if !channel_group::record(&line).await {
        if line.addressed {
            // Expected when an @ comes as both group events. Were the first of
            // them not marked as calling her, this is where the call was lost.
            info!(message_id = %line.message_id, "QQ line that called her was heard already");
        }
        return;
    }
    if line.addressed {
        channel_group::handle(line, String::new()).await;
        drop(permit);
        return;
    }
    drop(permit);
    channel_group::notice(line, String::new());
}

/// Groups are opt-in twice: the switch is on, and the `group_openid` is in the
/// allowlist. An empty allowlist lets no group in, so a bot pulled into an
/// arbitrary group does not answer there.
async fn qq_group_accepts(group_openid: &str) -> bool {
    let config = GLOBAL_DYNAMIC_CONFIG.read().await;
    config.qq_bot_enabled
        && config.qq_bot_groups_enabled
        && group_allowed(&config.qq_bot_group_ids, group_openid)
}

pub(crate) fn group_allowed(ids: &str, group_openid: &str) -> bool {
    let group_openid = group_openid.trim();
    !group_openid.is_empty() && ids.split(',').any(|allowed| allowed.trim() == group_openid)
}

/// Store the allowlist normalized: comma separated, no blanks, sorted, unique.
/// Group ids are opaque strings; keep them to the characters QQ uses.
pub fn normalize_group_ids(raw: &str) -> Result<String, String> {
    let mut ids: Vec<&str> = Vec::new();
    for part in raw
        .split(|ch: char| ch == ',' || ch == '，' || ch == ';' || ch == '；' || ch.is_whitespace())
    {
        let id = part.trim();
        if id.is_empty() {
            continue;
        }
        if id.len() > 128
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
        {
            return Err(format!("invalid group id `{id}`"));
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.sort_unstable();
    Ok(ids.join(","))
}

/// A human line in a group, from either group event. A line marked as a bot's
/// drops: two bots would answer each other without end. QQ does not say whether
/// it sends her own lines back; if it does, that mark is what keeps them out.
fn inbound_group_from_dispatch(event: &str, data: Option<&Value>) -> Option<GroupLine> {
    let called = match event {
        GROUP_AT_MESSAGE_CREATE => true,
        GROUP_MESSAGE_CREATE => false,
        _ => return None,
    };
    let data = data?;
    let msg_id = data.get("id")?.as_str()?.trim();
    if msg_id.is_empty() {
        return None;
    }
    let group_openid = data.get("group_openid")?.as_str()?.trim();
    if group_openid.is_empty() {
        return None;
    }
    let author = data.get("author")?;
    if author.get("bot").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let member_openid = author
        .get("member_openid")
        .or_else(|| author.get("id"))?
        .as_str()?
        .trim();
    if member_openid.is_empty() {
        return None;
    }
    let mentions = data
        .get("mentions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let text = read_qq_mentions(
        data.get("content").and_then(Value::as_str).unwrap_or(""),
        mentions,
    );
    let images = qq_group_images(data);
    if text.is_empty() && images.is_empty() {
        return None;
    }
    Some(GroupLine {
        platform: ChannelPlatform::Qq,
        chat: group_openid.to_string(),
        message_id: msg_id.to_string(),
        thread: None,
        from: member_openid.to_string(),
        display_name: group_display_name(author, member_openid),
        text,
        addressed: called || mentions.iter().any(mentions_her),
        reply_to: None,
        images,
        shown_as: None,
    })
}

/// Whether an entry of `mentions` is an @ of her by name, not of everyone.
fn mentions_her(mention: &Value) -> bool {
    mention.get("is_you").and_then(Value::as_bool) == Some(true)
        && mention.get("scope").and_then(Value::as_str) != Some("all")
}

/// What an @ in the content (the `id` of `<@id>` or `<@!id>`) reads as: others
/// by name, so who talks to whom still reads; her own and one nobody names, as
/// nothing.
fn read_qq_mention(id: &str, mentions: &[Value]) -> String {
    if id == "all" {
        return "@全体成员".to_string();
    }
    mentions
        .iter()
        .find(|mention| {
            ["member_openid", "id"]
                .into_iter()
                .any(|key| mention.get(key).and_then(Value::as_str) == Some(id))
        })
        .filter(|mention| !mentions_her(mention))
        .and_then(group_name)
        .map(|name| format!("@{name}"))
        .unwrap_or_default()
}

/// QQ puts a mention in the content as `<@openid>`; she reads the words.
fn read_qq_mentions(text: &str, mentions: &[Value]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<@") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('>') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let id = &after[..end];
        out.push_str(&read_qq_mention(
            id.strip_prefix('!').unwrap_or(id),
            mentions,
        ));
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    split_channel_text(&text, QQ_TEXT_LIMIT)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// What `user` goes by in the group, bounded: their name there first.
fn group_name(user: &Value) -> Option<String> {
    ["member_nickname", "nickname", "username", "name"]
        .into_iter()
        .filter_map(|key| user.get(key).and_then(Value::as_str))
        .map(plain_name)
        .find(|name| !name.is_empty())
}

fn plain_name(raw: &str) -> String {
    let name: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '<' | '>' | '：'))
        .take(40)
        .collect();
    name.trim().to_string()
}

fn group_display_name(author: &Value, member_openid: &str) -> String {
    group_name(author)
        .or_else(|| Some(plain_name(member_openid)).filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "群成员".to_string())
}

fn qq_group_images(data: &Value) -> Vec<GroupImage> {
    let mut images = Vec::new();
    for image in myriad_agent_rules::channel::parse_qq_c2c_images(data) {
        let key = if image.name.is_empty() {
            format!("qq-group:{}", image.url)
        } else {
            format!("qq-group:{}:{}", image.name, image.size)
        };
        images.push(GroupImage {
            key,
            fetch: ImageFetch::Url { url: image.url },
            hint: None,
            sticker: false,
        });
        if images.len() >= myriad_agent_rules::channel::GROUP_IMAGES {
            break;
        }
    }
    images
}

fn inbound_c2c_from_dispatch(data: Option<&Value>) -> Option<InboundC2cText> {
    let data = data?;
    let msg_id = data.get("id")?.as_str()?.trim();
    if msg_id.is_empty() {
        return None;
    }
    let user_openid = data.get("author")?.get("user_openid")?.as_str()?.trim();
    if user_openid.is_empty() {
        return None;
    }
    let content = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let images = myriad_agent_rules::channel::parse_qq_c2c_images(data);
    let (voices, files) =
        myriad_agent_rules::channel::parse_http_media_attachments(data.get("attachments"));
    if content.trim().is_empty() && images.is_empty() && voices.is_empty() && files.is_empty() {
        return None;
    }
    Some(InboundC2cText {
        msg_id: msg_id.to_string(),
        user_openid: user_openid.to_string(),
        content,
        images,
        voices,
        files,
    })
}

async fn fetch_access_token(
    app_id: &str,
    client_secret: &str,
) -> Result<AccessToken, ConnectFailureKind> {
    let client = qq_http_client().await?;
    let body = serde_json::json!({
        "appId": app_id,
        "clientSecret": client_secret,
    });
    let resp = client
        .post(AUTH_URL)
        .timeout(HTTP_TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(|err| {
            log_transport("QQ getAppAccessToken request failed", &err);
            ConnectFailureKind::Transient
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|err| {
        log_transport("QQ getAppAccessToken body failed", &err);
        ConnectFailureKind::Transient
    })?;
    let (token, expires_in) = parse_access_token_response(status, &text)?;
    Ok(AccessToken {
        header: format!("QQBot {token}"),
        expires_at: Instant::now() + Duration::from_secs(expires_in.max(1)),
    })
}

enum FetchGatewayError {
    TokenInvalid,
    Failure(ConnectFailureKind),
}

async fn fetch_gateway_url(auth_header: &str) -> Result<String, FetchGatewayError> {
    let client = qq_http_client().await.map_err(FetchGatewayError::Failure)?;
    let url = format!("{API_BASE}/gateway/bot");
    let resp = client
        .get(&url)
        .timeout(HTTP_TIMEOUT)
        .header("Authorization", auth_header)
        .send()
        .await
        .map_err(|err| {
            log_transport("QQ /gateway/bot request failed", &err);
            FetchGatewayError::Failure(ConnectFailureKind::Transient)
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    if myriad_agent_rules::channel::qq_token_needs_refresh(status, &text) {
        return Err(FetchGatewayError::TokenInvalid);
    }
    parse_gateway_url_response(status, &text).map_err(FetchGatewayError::Failure)
}

/// QQ HTTP must share the WSS egress story: site proxy when configured, otherwise
/// ignore process `HTTP_PROXY` so token/gateway probes do not succeed via Clash
/// while `connect_async` hangs on a direct path.
async fn qq_http_client() -> Result<reqwest::Client, ConnectFailureKind> {
    let proxy = http_client::ProxyConfig::from_dynamic_config().await;
    let builder = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent("Myriad/1.0");
    let builder = if proxy.should_use_proxy() {
        http_client::apply_proxy(builder, &proxy).map_err(|err| {
            log_transport("QQ HTTP client proxy build failed", &err);
            ConnectFailureKind::Transient
        })?
    } else {
        builder.no_proxy()
    };
    builder.build().map_err(|err| {
        log_transport("QQ HTTP client build failed", &err);
        ConnectFailureKind::Transient
    })
}

fn log_transport(context: &str, err: &impl std::fmt::Display) {
    let redacted = redact_secrets(&err.to_string());
    warn!(error = %redacted, "{context}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use myriad_agent_rules::channel::{ConnectFailure, classify_connect_failure};
    use serde_json::json;

    #[test]
    fn http_401_and_token_reject_are_permanent() {
        assert_eq!(
            classify_connect_failure(&ConnectFailure::HttpStatus {
                status: 401,
                body: "unauthorized",
            }),
            ConnectFailureKind::Permanent
        );
        assert_eq!(
            classify_connect_failure(&ConnectFailure::HttpStatus {
                status: 403,
                body: "forbidden",
            }),
            ConnectFailureKind::Permanent
        );
        assert_eq!(
            classify_connect_failure(&ConnectFailure::TokenRejected {
                body: "missing access_token",
            }),
            ConnectFailureKind::Permanent
        );
        assert_eq!(classify_gateway_close(4004), ConnectFailureKind::Permanent);
        assert_eq!(classify_gateway_close(4014), ConnectFailureKind::Permanent);
    }

    #[test]
    fn transport_and_5xx_are_transient() {
        assert_eq!(
            classify_connect_failure(&ConnectFailure::HttpStatus {
                status: 500,
                body: "oops",
            }),
            ConnectFailureKind::Transient
        );
        assert_eq!(classify_gateway_close(4009), ConnectFailureKind::Transient);
        assert_eq!(
            classify_connect_failure(&ConnectFailure::HttpStatus {
                status: 200,
                body: r#"{"code":100001}"#,
            }),
            ConnectFailureKind::Transient
        );
    }

    #[test]
    fn error_display_is_redacted_for_assignment_keys() {
        let raw = "qq_bot_app_secret=super-secret-qq-value clientSecret=also-secret-value";
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("super-secret-qq-value"));
        assert!(!redacted.contains("also-secret-value"));
    }

    #[test]
    fn fingerprint_intent_matches_rules() {
        let ready = CredentialFingerprint {
            enabled: true,
            app_id: "102123456".into(),
            has_secret: true,
            secret: Some("s".into()),
        };
        assert_eq!(ready.intent(), WorkerIntent::Run);

        let off = CredentialFingerprint {
            enabled: false,
            app_id: "102123456".into(),
            has_secret: true,
            secret: Some("s".into()),
        };
        assert_eq!(off.intent(), WorkerIntent::Stop);
    }

    #[test]
    fn c2c_dispatch_uses_user_openid() {
        let event = inbound_c2c_from_dispatch(Some(&json!({
            "id": "m1",
            "content": "帮我查天气",
            "author": { "user_openid": "openid-a" },
            "timestamp": "2026-09-06T12:00:00+08:00"
        })))
        .expect("c2c");
        assert_eq!(event.msg_id, "m1");
        assert_eq!(event.user_openid, "openid-a");
        assert_eq!(event.content, "帮我查天气");
        assert!(
            inbound_c2c_from_dispatch(Some(&json!({
                "id": "m2",
                "author": { "id": "guild-user" }
            })))
            .is_none()
        );
    }

    #[test]
    fn group_dispatch_uses_group_and_member_openids() {
        let line = inbound_group_from_dispatch(
            GROUP_AT_MESSAGE_CREATE,
            Some(&json!({
                "id": "gm1",
                "content": "<@!bot-openid> 帮我查天气",
                "group_openid": "group-a",
                "author": { "member_openid": "member-a", "nickname": "小明" },
                "timestamp": "2026-11-14T12:00:00+08:00"
            })),
        )
        .expect("group line");
        assert_eq!(line.platform, ChannelPlatform::Qq);
        assert_eq!(line.chat, "group-a");
        assert_eq!(line.message_id, "gm1");
        assert_eq!(line.from, "member-a");
        assert_eq!(line.display_name, "小明");
        assert_eq!(line.text, "帮我查天气");
        assert!(line.addressed);
        assert_eq!(line.venue(), "qq:group-a");
    }

    #[test]
    fn group_dispatch_drops_mentions_only_and_empty_lines() {
        assert!(
            inbound_group_from_dispatch(
                GROUP_AT_MESSAGE_CREATE,
                Some(&json!({
                    "id": "gm2",
                    "content": "<@!bot-openid>",
                    "group_openid": "group-a",
                    "author": { "member_openid": "member-a" }
                }))
            )
            .is_none()
        );
        assert!(
            inbound_group_from_dispatch(
                GROUP_AT_MESSAGE_CREATE,
                Some(&json!({
                    "id": "gm3",
                    "content": "没有组",
                    "group_openid": "",
                    "author": { "member_openid": "member-a" }
                }))
            )
            .is_none()
        );
        let line = inbound_group_from_dispatch(
            GROUP_AT_MESSAGE_CREATE,
            Some(&json!({
                "id": "gm4",
                "content": "<@!bot-openid> 看 <@!someone> 这个",
                "group_openid": "group-a",
                "author": { "member_openid": "member-a" }
            })),
        )
        .expect("group line");
        assert_eq!(line.text, "看 这个");
        assert_eq!(line.display_name, "member-a");
    }

    fn full_line(extra: Value) -> Option<GroupLine> {
        let mut data = json!({
            "id": "gm5",
            "content": "今晚吃什么",
            "group_openid": "group-a",
            "author": {
                "id": "member-a", "member_openid": "member-a",
                "member_role": "member", "username": "小明", "bot": false
            },
            "message_type": 0,
            "timestamp": "2026-12-21T12:00:00+08:00"
        });
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        inbound_group_from_dispatch(GROUP_MESSAGE_CREATE, Some(&data))
    }

    #[test]
    fn a_line_in_full_mode_is_heard_and_speaks_to_her_only_when_it_names_her() {
        let line = full_line(json!({})).expect("group line");
        assert!(!line.addressed);
        assert_eq!(line.text, "今晚吃什么");
        assert_eq!(line.display_name, "小明");

        let her = json!({ "member_openid": "bot-a", "is_you": true, "scope": "single" });
        let called = full_line(json!({ "content": "<@bot-a> 在吗", "mentions": [her] })).unwrap();
        assert!(called.addressed);
        assert_eq!(called.text, "在吗");

        // Someone else, or everyone, is not her.
        let other = full_line(json!({
            "content": "<@member-b> 你说呢",
            "mentions": [{
                "member_openid": "member-b", "member_nickname": "阿<绿>",
                "username": "green", "is_you": false, "scope": "single"
            }]
        }))
        .unwrap();
        assert!(!other.addressed);
        assert_eq!(other.text, "@阿绿 你说呢");
        let everyone = full_line(json!({
            "content": "<@all> 开会",
            "mentions": [{ "id": "all", "is_you": true, "scope": "all" }]
        }))
        .unwrap();
        assert!(!everyone.addressed);
        assert_eq!(everyone.text, "@全体成员 开会");
    }

    #[test]
    fn both_group_events_read_one_message_the_same() {
        let data = json!({
            "id": "gm6", "content": "在吗", "group_openid": "group-a",
            "author": { "member_openid": "member-a" },
            "mentions": [{ "member_openid": "bot-a", "is_you": true }]
        });
        let lines = [GROUP_AT_MESSAGE_CREATE, GROUP_MESSAGE_CREATE]
            .map(|event| inbound_group_from_dispatch(event, Some(&data)).unwrap());
        assert_eq!(lines[0], lines[1]);
        assert!(lines[0].addressed);
    }

    #[test]
    fn bots_lines_and_other_events_are_not_group_lines() {
        let bot = json!({ "author": { "member_openid": "bot-a", "bot": true } });
        assert!(full_line(bot).is_none());
        let data = json!({
            "id": "gm7", "content": "你好", "group_openid": "group-a",
            "author": { "member_openid": "member-a" }
        });
        assert!(inbound_group_from_dispatch("GROUP_ADD_ROBOT", Some(&data)).is_none());
    }

    #[test]
    fn group_allowlist_is_exact_and_empty_lets_nobody_in() {
        assert!(!group_allowed("", "group-a"));
        assert!(group_allowed("group-a,group-b", "group-a"));
        assert!(group_allowed(" group-a , group-b ", "group-a"));
        assert!(!group_allowed("group-a", "group"));
        assert!(!group_allowed("group-a", "group-a2"));
    }

    #[test]
    fn group_ids_normalize_sorted_unique() {
        assert_eq!(
            normalize_group_ids(" group-b，group-a group-b ").unwrap(),
            "group-a,group-b"
        );
        assert_eq!(normalize_group_ids("  ").unwrap(), "");
        assert!(normalize_group_ids("group-a,bad!group").is_err());
        assert!(normalize_group_ids("group-a,<bad>").is_err());
    }

    #[test]
    fn identify_intents_cover_group_and_c2c_only() {
        assert_eq!(GROUP_AND_C2C_EVENT, 1 << 25);
        assert_eq!(GROUP_AND_C2C_EVENT & (1 << 9), 0);
        assert_eq!(GROUP_AND_C2C_EVENT & (1 << 30), 0);
    }

    #[tokio::test]
    async fn status_snapshot_starts_offline_and_records_phase() {
        let fingerprint = CredentialFingerprint {
            enabled: true,
            app_id: "102".into(),
            has_secret: true,
            secret: Some("s".into()),
        };
        publish_status(QqBotPhase::Connecting, &fingerprint).await;
        let status = current_status().await;
        assert_eq!(status.phase, QqBotPhase::Connecting);
        assert!(status.enabled);
        assert!(status.has_app_id);
        assert!(status.has_secret);
        publish_phase(QqBotPhase::Online).await;
        assert_eq!(current_status().await.phase, QqBotPhase::Online);
    }
}

/// Outbound retries can outlive the Gateway session that received the message.
pub(crate) async fn outbound_auth_header() -> Result<String, ConnectFailureKind> {
    static TOKEN: OnceLock<tokio::sync::Mutex<Option<(String, AccessToken)>>> = OnceLock::new();
    let scope = crate::services::channel_pairing::credential_scope("qq").await;
    let mut cached = TOKEN
        .get_or_init(|| tokio::sync::Mutex::new(None))
        .lock()
        .await;
    if let Some((saved_scope, token)) = cached.as_ref() {
        if saved_scope == &scope && !token.needs_refresh() {
            return Ok(token.header.clone());
        }
    }
    let fingerprint = CredentialFingerprint::from_config(&*GLOBAL_DYNAMIC_CONFIG.read().await);
    let token = fetch_access_token(
        &fingerprint.app_id,
        fingerprint
            .secret
            .as_deref()
            .ok_or(ConnectFailureKind::Permanent)?,
    )
    .await?;
    let header = token.header.clone();
    *cached = Some((scope, token));
    Ok(header)
}

#[cfg(test)]
mod ingress_tests {
    use super::*;

    #[tokio::test]
    async fn rejected_ingress_keeps_qq_sequence() {
        let text = serde_json::json!({"op": 0, "t": "C2C_MESSAGE_CREATE", "s": 99,
            "d": {"dense": vec![0; 300_000]}})
        .to_string();
        assert!(text.len() < crate::services::bot_ingress::MAX_GATEWAY_MESSAGE_BYTES);
        let mut seq = 7;
        assert!(matches!(
            handle_payload(&text, &mut seq, "token").await,
            Some(ConnectFailureKind::Transient)
        ));
        assert_eq!(seq, 7);
    }

    /// `(answer, seq)` for a group line too large to take in, seq 7 before it.
    async fn oversized_group_line(event: &str, group: &str) -> (Option<ConnectFailureKind>, u64) {
        let text = serde_json::json!({"op": 0, "t": event, "s": 99, "d": {
            "id": "busy-1", "content": "在吗", "group_openid": group,
            "author": {"member_openid": "member-a"},
            "dense": vec![0; 300_000],
        }})
        .to_string();
        let mut seq = 7;
        let answer = handle_payload(&text, &mut seq, "token").await;
        (answer, seq)
    }

    #[tokio::test]
    async fn rejected_ingress_reconnects_only_for_a_group_line_that_called_her() {
        let mut turn = crate::config::settings_turn::SettingsTurn::take().await;
        turn.set(|config| &mut config.qq_bot_enabled, true).await;
        turn.set(|config| &mut config.qq_bot_groups_enabled, true)
            .await;
        turn.set(
            |config| &mut config.qq_bot_group_ids,
            "group-busy".to_string(),
        )
        .await;

        let (answer, seq) = oversized_group_line(GROUP_AT_MESSAGE_CREATE, "group-busy").await;
        assert!(matches!(answer, Some(ConnectFailureKind::Transient)));
        assert_eq!(seq, 7, "it is not reported as handled");
        // The rest of the group's talk is let go, and the connection stays.
        let (answer, seq) = oversized_group_line(GROUP_MESSAGE_CREATE, "group-busy").await;
        assert!(answer.is_none());
        assert_eq!(seq, 99);
        // A group she is not in takes no room at all.
        let (answer, seq) = oversized_group_line(GROUP_AT_MESSAGE_CREATE, "group-other").await;
        assert!(answer.is_none());
        assert_eq!(seq, 99);
        turn.put_back().await;
    }
}
