//! Remote client for a See-through Gradio Space: Myriad's own by default, or
//! any other the owner names. A Space that serves `decompose` fits the portrait
//! on a canvas of its own shape; one that does not (the public demo) pads it to
//! a square through `inference`, as before.
//!
//! The model is deliberately never loaded by Myriad. Character pixels leave
//! the host only after the site owner explicitly asks for decomposition, and
//! the Hugging Face credential is resolved only for these outbound requests.

use reqwest::{Client, RequestBuilder, StatusCode, Url, multipart};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::OnceLock, time::Duration};

mod remote_files;
use remote_files::FileKey;
pub use remote_files::forget_list_kept_in;

/// Myriad's copy of the demo, serving `decompose`: used unless the owner names
/// another Space. Calls count against the caller's ZeroGPU quota, not its owner's.
pub const DEFAULT_SPACE: &str = "SomekawaHitomi/see-through-demo";
/// The canvas (width x height) a Space with `decompose` fits portraits on: one
/// shape that bust (3:4) and full-body (9:16) portraits both fill well, at
/// about the 1280x1280 pixels LayerDiff 3D was trained with.
pub const CANVAS: &str = "1088x1664";
/// A standing figure's picture is enlarged to 4096 px tall before it is decomposed in tiles.
pub(crate) const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_CONTROL_RESPONSE_BYTES: usize = 512 * 1024;
/// A figure stitched from tiles is a PSD at its enlarged picture's size.
const MAX_PSD_BYTES: usize = 96 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// How long a call waits for its answer when others of its job may be ahead
/// of it in the Space's queue: a job sends its decompositions, their checks
/// and its turns' judgements together, and a Space that runs one at a time
/// answers the last only after all the others.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How many decompositions are sent to the Space at once. A bust's job sends
/// five together (its front and its four turns); a full-body job's head
/// sends its five first and the four behind them (two tiles, the body's two)
/// once those are in hand, so a turn drawn again meanwhile can make six, and
/// one past six waits for a place (`Busy`). A ZeroGPU Space runs a few of
/// them at a time on separate GPUs and queues the rest in the order they
/// came.
const DECOMPOSE_AT_ONCE: usize = 6;
/// Asking the Space whether a file it was sent before is still there.
const FILE_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// Super-resolution runs on the Space's CPUs: minutes for a large picture.
const UPSCALE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Fitting the turn keys runs on the Space's CPU for many minutes.
const KEYFORMS_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const MAX_KEYFORMS_JSON_BYTES: usize = 32 * 1024 * 1024;
/// A ZeroGPU Space sleeps after two idle days and cannot be kept awake; how
/// long a decomposition waits for one to wake, and how often it looks.
const WAKE_TIMEOUT: Duration = Duration::from_secs(8 * 60);
const WAKE_POLL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecomposeOptions {
    pub resolution: u16,
    pub seed: u16,
    pub split_arms_and_legs: bool,
    /// The hair from a pass of its own (the Space's `decompose_hair`): the body
    /// tags run again on the hair's box at the head pass's scale. A Space
    /// without it decomposes plainly.
    pub hair_pass: bool,
}

impl Default for DecomposeOptions {
    fn default() -> Self {
        Self {
            // Request the Space's upper bound so layer edges stay sharp enough
            // for Anime2.5D. 768 remains valid if a caller asks for it.
            resolution: 1280,
            seed: 42,
            // Myriad requires separate left/right rigid arm fragments. Lower
            // limb layers may be returned too, but the upper-body compiler
            // deliberately ignores them.
            split_arms_and_legs: true,
            hair_pass: false,
        }
    }
}

impl DecomposeOptions {
    pub fn validate(self) -> Result<Self, SeeThroughError> {
        if !(768..=1280).contains(&self.resolution) || self.resolution % 64 != 0 {
            return Err(SeeThroughError::InvalidInput(
                "See-through resolution must be 768–1280 in steps of 64".to_string(),
            ));
        }
        if self.seed > 9999 {
            return Err(SeeThroughError::InvalidInput(
                "See-through seed must be between 0 and 9999".to_string(),
            ));
        }
        Ok(self)
    }
}

#[derive(Debug)]
pub struct DecomposeOutput {
    pub psd: Vec<u8>,
}

/// A Hugging Face Space running See-through, by its `owner/name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
    name: String,
    base: Url,
}

impl Space {
    pub fn parse(name: &str) -> Result<Self, SeeThroughError> {
        let name = name.trim();
        let invalid = || {
            SeeThroughError::InvalidInput(
                "See-through Space must be an owner/name Hugging Face Space id".to_string(),
            )
        };
        let (owner, repo) = name.split_once('/').ok_or_else(invalid)?;
        let part = |value: &str| {
            !value.is_empty()
                && value.len() <= 96
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !value.starts_with(['-', '.'])
                && !value.ends_with(['-', '.'])
        };
        if !part(owner) || !part(repo) {
            return Err(invalid());
        }
        // Spaces are served at owner-name.hf.space, lower case, with `_` and `.` as `-`.
        let subdomain = format!("{owner}-{repo}")
            .to_ascii_lowercase()
            .replace(['_', '.'], "-");
        let base = Url::parse(&format!("https://{subdomain}.hf.space")).map_err(|_| invalid())?;
        Ok(Self {
            name: name.to_string(),
            base,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base.as_str().trim_end_matches('/'))
    }

    fn runtime_url(&self) -> String {
        format!("https://huggingface.co/api/spaces/{}/runtime", self.name)
    }
}

/// What a Space's stage on the Hub means for a decomposition about to start.
#[derive(Debug, PartialEq, Eq)]
enum Readiness {
    Running,
    /// Asleep: a request wakes it.
    Asleep,
    /// Building or starting: wait.
    Starting,
    /// Paused by its owner, or broken: waiting will not help.
    Unavailable,
}

fn readiness(stage: &str) -> Readiness {
    match stage {
        "RUNNING" => Readiness::Running,
        "SLEEPING" => Readiness::Asleep,
        "BUILDING" | "RUNNING_BUILDING" | "APP_STARTING" | "RUNNING_APP_STARTING" | "STOPPED" => {
            Readiness::Starting
        }
        _ => Readiness::Unavailable,
    }
}

/// The Space the owner named, or Myriad's own.
pub fn configured_space(config: &crate::config::DynamicConfig) -> Space {
    config
        .see_through_space
        .as_deref()
        .and_then(|name| Space::parse(name).ok())
        .unwrap_or_else(|| Space::parse(DEFAULT_SPACE).expect("the default Space id is valid"))
}

#[derive(Debug)]
pub enum SeeThroughError {
    NotConfigured,
    Busy,
    InvalidInput(String),
    Authentication,
    Quota,
    Timeout,
    Transport(String),
    Upstream {
        stage: &'static str,
        status: u16,
    },
    /// The Space ended the job with an error: its message, when it gave one
    /// (a ZeroGPU quota or GPU shortage, or an exception in the Space).
    Rejected(Option<String>),
    InvalidOutput(String),
    /// Still starting after `WAKE_TIMEOUT`.
    Waking,
    /// Paused, failed to build, or crashed: its stage on the Hub.
    SpaceUnavailable(String),
}

impl SeeThroughError {
    /// Whether the Space said it could not get a GPU for this caller (ZeroGPU quota or none free).
    pub fn is_gpu_shortage(&self) -> bool {
        match self {
            Self::Quota => true,
            Self::Rejected(Some(message)) => {
                let message = message.to_ascii_lowercase();
                message.contains("quota") || message.contains("zerogpu") || message.contains("gpu")
            }
            _ => false,
        }
    }

    /// Whether the Space, ending the job with an error, said it failed in
    /// itself rather than over what it was handed: it ran out of memory (on
    /// the GPU or off it), or could not load its model or write its files.
    /// Told only by its message's words; a job ended with no message, or with
    /// words not of these, cannot be told apart from a refusal of its input.
    pub fn is_space_fault(&self) -> bool {
        const SAID: &[&str] = &[
            "out of memory",
            "outofmemory",
            "memoryerror",
            "cuda error",
            "cudnn",
            "failed to load",
            "could not load",
            "unable to load",
            "error loading",
            "error while loading",
            "checkpoint",
            "safetensors",
            "no space left on device",
        ];
        match self {
            Self::Rejected(Some(message)) => {
                let message = message.to_ascii_lowercase();
                SAID.iter().any(|said| message.contains(said))
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for SeeThroughError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConfigured => formatter.write_str("Hugging Face API token is not configured"),
            Self::Busy => formatter.write_str("A See-through decomposition is already running"),
            Self::InvalidInput(message)
            | Self::Transport(message)
            | Self::InvalidOutput(message) => formatter.write_str(message),
            Self::Authentication => formatter.write_str("Hugging Face rejected the API token"),
            Self::Quota => formatter.write_str("Hugging Face ZeroGPU quota is exhausted"),
            Self::Timeout => formatter.write_str("See-through inference timed out"),
            Self::Upstream { stage, status } => {
                write!(formatter, "See-through {stage} returned HTTP {status}")
            }
            Self::Rejected(Some(message)) => write!(formatter, "See-through rejected the job: {message}"),
            Self::Rejected(None) => formatter.write_str(
                "See-through rejected the job without a reason; check the Hugging Face token and quota",
            ),
            Self::Waking => formatter.write_str("The See-through Space is still starting"),
            Self::SpaceUnavailable(stage) => {
                write!(formatter, "The See-through Space cannot run ({stage})")
            }
        }
    }
}

impl std::error::Error for SeeThroughError {}

pub fn validate_hf_token(token: &str) -> Result<String, SeeThroughError> {
    let token = token.trim();
    if token.len() < 20
        || token.len() > 512
        || !token.starts_with("hf_")
        || token.chars().any(char::is_whitespace)
        || !token
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(SeeThroughError::InvalidInput(
            "Hugging Face token must be a valid hf_… access token".to_string(),
        ));
    }
    Ok(token.to_string())
}

pub fn configured_hf_token(config: &crate::config::DynamicConfig) -> Option<String> {
    config
        .see_through_hf_token
        .as_deref()
        .and_then(|value| validate_hf_token(value).ok())
        .or_else(|| {
            ["HF_TOKEN", "HUGGING_FACE_HUB_TOKEN"]
                .into_iter()
                .find_map(|key| std::env::var(key).ok())
                .and_then(|value| validate_hf_token(&value).ok())
        })
}

fn decompose_gate() -> &'static tokio::sync::Semaphore {
    static GATE: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Semaphore::new(DECOMPOSE_AT_ONCE))
}

/// A place among the decompositions sent at once, or `Busy`: the caller
/// decides whether to wait.
fn decompose_permit() -> Result<tokio::sync::SemaphorePermit<'static>, SeeThroughError> {
    decompose_gate()
        .try_acquire()
        .map_err(|_| SeeThroughError::Busy)
}

/// One fit at a time. It runs on the Space's CPUs, so it is not held up by,
/// and does not hold up, the decompositions on its GPUs.
fn fit_gate() -> &'static tokio::sync::Semaphore {
    static GATE: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    GATE.get_or_init(|| tokio::sync::Semaphore::new(1))
}

#[derive(Clone)]
pub struct SeeThroughClient {
    client: Client,
    token: String,
    space: Space,
    /// Whether the Space serves `hair_fit`, once it was asked: a job asks
    /// for five at most, four of them together.
    serves_hair_fit: std::sync::Arc<tokio::sync::OnceCell<bool>>,
    /// Which files are on the Space already, as the owner of the job this
    /// client works for knows them (`keeping_files_in`).
    files: std::sync::Arc<remote_files::Kept>,
}

impl SeeThroughClient {
    pub async fn new(token: String, space: Space) -> Result<Self, SeeThroughError> {
        let token = validate_hf_token(&token)?;
        let proxy = crate::services::http_client::ProxyConfig::from_dynamic_config().await;
        let builder = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Myriad-Merope/See-through");
        let client = crate::services::http_client::apply_proxy(builder, &proxy)
            .map_err(|error| SeeThroughError::Transport(error.to_string()))?
            .build()
            .map_err(|error| SeeThroughError::Transport(error.to_string()))?;
        Ok(Self {
            client,
            token,
            space,
            serves_hair_fit: Default::default(),
            files: remote_files::list_kept_in(None),
        })
    }

    /// This client working for the owner whose storage is at `root`: the
    /// files it finds on the Space, and those it puts there, are that
    /// owner's to know, kept in its storage (`remote_files`).
    pub fn keeping_files_in(mut self, root: &std::path::Path) -> Self {
        self.files = remote_files::list_kept_in(Some(root));
        self
    }

    /// The file this client's list of files on the Space is kept in; None
    /// for a list in memory only.
    #[cfg(test)]
    pub fn files_kept_at(&self) -> Option<std::path::PathBuf> {
        self.files.file()
    }

    /// A client for tests of what is refused before anything is asked of the Space.
    #[cfg(test)]
    pub fn offline() -> Self {
        Self {
            client: Client::new(),
            token: String::new(),
            space: Space::parse(DEFAULT_SPACE).expect("the default Space id is valid"),
            serves_hair_fit: Default::default(),
            files: remote_files::list_kept_in(None),
        }
    }

    fn authenticated(&self, request: RequestBuilder) -> RequestBuilder {
        request.bearer_auth(&self.token)
    }

    pub async fn decompose(
        &self,
        image: axum::body::Bytes,
        media_type: &str,
        options: DecomposeOptions,
    ) -> Result<DecomposeOutput, SeeThroughError> {
        let _permit = decompose_permit()?;
        let options = options.validate()?;
        validate_image(&image, media_type)?;

        self.wait_until_running().await?;
        let canvas = self.serves_canvas().await?;
        let hair_pass = canvas && options.hair_pass && self.serves("decompose_hair").await?;
        let remote_path = self.upload(image, media_type).await?;
        let endpoint = if hair_pass {
            "decompose_hair"
        } else if canvas {
            "decompose"
        } else {
            "inference"
        };
        let file = json!({
            "path": remote_path,
            "orig_name": "character.png",
            "meta": { "_type": "gradio.FileData" }
        });
        let data = if hair_pass {
            // Canvas, seed, left/right split, the hair pass on the head's scale.
            json!([
                file,
                CANVAS,
                options.seed,
                options.split_arms_and_legs,
                "head"
            ])
        } else if canvas {
            // Canvas, seed, left/right split, output scale, SDXL size condition.
            json!([
                file,
                CANVAS,
                options.seed,
                options.split_arms_and_legs,
                1,
                "trained"
            ])
        } else {
            json!([
                file,
                options.resolution,
                options.seed,
                options.split_arms_and_legs
            ])
        };
        let event_id = self.start(endpoint, data).await?;
        let data = self.await_data(endpoint, &event_id, QUEUE_TIMEOUT).await?;
        let psd = self
            .download_psd(output_file_at(&self.space, &data, 0)?)
            .await?;
        Ok(DecomposeOutput { psd })
    }

    /// The Space's `keyforms`: each part of the front decomposition fitted onto
    /// four decompositions of the head turned toward image right and left,
    /// raised and lowered. Returns the keys (JSON) and the front decomposition
    /// with what the turns uncover baked in. Waits its turn behind a running
    /// fit rather than refusing.
    /// Keys for the turned decompositions. `pictures` are the five drawings
    /// that were decomposed (front, then as `turned`): the fit matches the
    /// keys against them, not only against the decompositions.
    pub async fn turn_keyforms(
        &self,
        front: Vec<u8>,
        turned: [Vec<u8>; 4],
        pictures: [(Vec<u8>, String); 5],
    ) -> Result<TurnKeyformsOutput, SeeThroughError> {
        let _permit = fit_gate()
            .acquire()
            .await
            .map_err(|_| SeeThroughError::Busy)?;
        for psd in std::iter::once(&front).chain(turned.iter()) {
            validate_psd(psd)?;
        }
        for (picture, media_type) in &pictures {
            if picture.is_empty()
                || picture.len() > MAX_IMAGE_BYTES
                || image_extension(media_type).is_none()
            {
                return Err(SeeThroughError::InvalidInput(
                    "A picture for the turn keys must be a PNG, JPEG, or WebP up to 32 MB"
                        .to_string(),
                ));
            }
        }
        self.wait_until_running().await?;
        let mut files = Vec::with_capacity(10);
        for (index, psd) in std::iter::once(front).chain(turned).enumerate() {
            let path = self
                .upload_file(
                    psd,
                    &format!("decomposition-{index}.psd"),
                    "image/vnd.adobe.photoshop",
                )
                .await?;
            files.push(json!({
                "path": path,
                "orig_name": format!("decomposition-{index}.psd"),
                "meta": { "_type": "gradio.FileData" }
            }));
        }
        for (index, (picture, media_type)) in pictures.into_iter().enumerate() {
            let name = format!(
                "picture-{index}.{}",
                image_extension(&media_type).unwrap_or("png")
            );
            let path = self.upload_file(picture, &name, &media_type).await?;
            files.push(json!({
                "path": path,
                "orig_name": name,
                "meta": { "_type": "gradio.FileData" }
            }));
        }
        let event_id = self.start("keyforms", Value::Array(files)).await?;
        let data = self
            .await_data("keyforms", &event_id, KEYFORMS_TIMEOUT)
            .await?;
        let keys = output_file_at(&self.space, &data, 0)?;
        let psd = output_file_at(&self.space, &data, 1)?;
        let keyforms = self
            .download(keys, "keyforms download", MAX_KEYFORMS_JSON_BYTES)
            .await?;
        serde_json::from_slice::<Value>(&keyforms).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through returned invalid keyforms".to_string())
        })?;
        let psd = self.download_psd(psd).await?;
        Ok(TurnKeyformsOutput { keyforms, psd })
    }

    /// The Space's `check`: whether the fit can key from a decomposition (one
    /// whose face took in the hair at its sides, whose headwear took in the
    /// outfit, or whose ears took in the head cannot). A Space without the
    /// endpoint (an older deployment) passes every decomposition.
    pub async fn check_decomposition(
        &self,
        psd: Vec<u8>,
    ) -> Result<DecompositionCheck, SeeThroughError> {
        validate_psd(&psd)?;
        self.wait_until_running().await?;
        if !self.serves("check").await? {
            return Ok(DecompositionCheck::unchecked());
        }
        let path = self
            .upload_file(psd, "decomposition.psd", "image/vnd.adobe.photoshop")
            .await?;
        let file = json!({
            "path": path,
            "orig_name": "decomposition.psd",
            "meta": { "_type": "gradio.FileData" }
        });
        let event_id = self.start("check", json!([file])).await?;
        let data = self.await_data("check", &event_id, QUEUE_TIMEOUT).await?;
        data.as_array()
            .and_then(|values| values.first())
            .cloned()
            .and_then(|check| serde_json::from_value(check).ok())
            .ok_or_else(|| {
                SeeThroughError::InvalidOutput(
                    "See-through returned an invalid decomposition check".to_string(),
                )
            })
    }

    /// The Space's `check_turns`: which generated turns redraw the character
    /// beyond what keys of the front drawing can follow, so are worth drawing
    /// again. `pictures` are the front drawing and the turned ones (right,
    /// left, raised, lowered). A Space without the endpoint finds none bad.
    pub async fn check_turned_pictures(
        &self,
        front: Vec<u8>,
        pictures: [(Vec<u8>, String); 5],
    ) -> Result<TurnedPicturesCheck, SeeThroughError> {
        validate_psd(&front)?;
        self.wait_until_running().await?;
        if !self.serves("check_turns").await? {
            return Ok(TurnedPicturesCheck::default());
        }
        let path = self
            .upload_file(front, "decomposition-0.psd", "image/vnd.adobe.photoshop")
            .await?;
        let mut files = vec![json!({
            "path": path,
            "orig_name": "decomposition-0.psd",
            "meta": { "_type": "gradio.FileData" }
        })];
        for (index, (picture, media_type)) in pictures.into_iter().enumerate() {
            let name = format!(
                "picture-{index}.{}",
                image_extension(&media_type).unwrap_or("png")
            );
            let path = self.upload_file(picture, &name, &media_type).await?;
            files.push(json!({
                "path": path,
                "orig_name": name,
                "meta": { "_type": "gradio.FileData" }
            }));
        }
        let event_id = self.start("check_turns", Value::Array(files)).await?;
        let data = self
            .await_data("check_turns", &event_id, REQUEST_TIMEOUT)
            .await?;
        data.as_array()
            .and_then(|values| values.first())
            .cloned()
            .and_then(|check| serde_json::from_value(check).ok())
            .ok_or_else(|| {
                SeeThroughError::InvalidOutput(
                    "See-through returned an invalid turned pictures check".to_string(),
                )
            })
    }

    /// The Space's `judge_turn`: whether one turned drawing keeps what a turn
    /// keeps of the front one (its fringe, its head's size, the body, how
    /// open the eyes are). `None`
    /// when the Space has no judge (the drawing is then fitted as drawn).
    pub async fn judge_turn(
        &self,
        front: (Vec<u8>, (Vec<u8>, String)),
        turned: (Vec<u8>, (Vec<u8>, String)),
        side: &str,
    ) -> Result<Option<TurnJudgement>, SeeThroughError> {
        validate_psd(&front.0)?;
        validate_psd(&turned.0)?;
        self.wait_until_running().await?;
        if !self.serves("judge_turn").await? {
            return Ok(None);
        }
        let file = |path: String, name: &str| json!({ "path": path, "orig_name": name, "meta": { "_type": "gradio.FileData" } });
        let mut files = Vec::new();
        for (label, (psd, (picture, media_type))) in [("front", front), ("turned", turned)] {
            let psd_name = format!("{label}.psd");
            let psd = self
                .upload_file(psd, &psd_name, "image/vnd.adobe.photoshop")
                .await?;
            let png_name = format!("{label}.{}", image_extension(&media_type).unwrap_or("png"));
            let png = self.upload_file(picture, &png_name, &media_type).await?;
            files.push((file(psd, &psd_name), file(png, &png_name)));
        }
        let [(front_psd, front_png), (turned_psd, turned_png)]: [_; 2] =
            files.try_into().expect("two drawings");
        let data = json!([front_psd, turned_psd, front_png, turned_png, side]);
        let event_id = self.start("judge_turn", data).await?;
        let data = self
            .await_data("judge_turn", &event_id, QUEUE_TIMEOUT)
            .await?;
        data.as_array()
            .and_then(|values| values.first())
            .cloned()
            .and_then(|judged| serde_json::from_value(judged).ok())
            .map(Some)
            .ok_or_else(|| {
                SeeThroughError::InvalidOutput(
                    "See-through returned an invalid turn judgement".to_string(),
                )
            })
    }

    /// The Space's `short_hair`: a decomposition without the long back hair
    /// made up under the clothes, for a character whose hair ends no lower
    /// than the shoulders.
    pub async fn short_hair(&self, psd: Vec<u8>) -> Result<ShortHair, SeeThroughError> {
        validate_psd(&psd)?;
        self.wait_until_running().await?;
        if !self.serves("short_hair").await? {
            return Ok(ShortHair::Clear);
        }
        let path = self
            .upload_file(psd, "decomposition.psd", "image/vnd.adobe.photoshop")
            .await?;
        let file = json!({
            "path": path,
            "orig_name": "decomposition.psd",
            "meta": { "_type": "gradio.FileData" }
        });
        let event_id = self.start("short_hair", json!([file])).await?;
        let data = self
            .await_data("short_hair", &event_id, REQUEST_TIMEOUT)
            .await?;
        match hair_taken(&data)? {
            (_, 1..) => Ok(ShortHair::Untold),
            (0, 0) => Ok(ShortHair::Clear),
            _ => {
                let psd = output_file_at(&self.space, &data, 1)?;
                self.download_psd(psd).await.map(ShortHair::Without)
            }
        }
    }

    /// The Space's `hair_fit`: how closely the front hair of a front
    /// decomposition is fitted onto a turned one's, as the full fit's report
    /// has it for that turn (`fit/front-hair/<side>/outline`: its first step,
    /// which needs only these two). Seconds on the Space's CPUs, where the
    /// fit takes minutes.
    pub async fn hair_fit(
        &self,
        front: Vec<u8>,
        turned: Vec<u8>,
    ) -> Result<HairFit, SeeThroughError> {
        validate_psd(&front)?;
        validate_psd(&turned)?;
        self.wait_until_running().await?;
        let served = self
            .serves_hair_fit
            .get_or_try_init(|| self.serves("hair_fit"))
            .await?;
        if !*served {
            return Ok(HairFit::Unsupported);
        }
        let file = |path: String, name: &str| json!({ "path": path, "orig_name": name, "meta": { "_type": "gradio.FileData" } });
        let front = self
            .upload_file(front, "front.psd", "image/vnd.adobe.photoshop")
            .await?;
        let turned = self
            .upload_file(turned, "turned.psd", "image/vnd.adobe.photoshop")
            .await?;
        let data = json!([file(front, "front.psd"), file(turned, "turned.psd")]);
        let event_id = self.start("hair_fit", data).await?;
        // Its caller gives up on it sooner: the fit's report tells the same.
        let data = self
            .await_data("hair_fit", &event_id, REQUEST_TIMEOUT)
            .await?;
        hair_fit_outline(&data).map(HairFit::Outline)
    }

    /// The Space's `upscale`: a portrait, a standing figure's or a bust's,
    /// enlarged to 4096 px tall by super-resolution (as it is when near that already). None when
    /// the Space has no such endpoint.
    pub async fn upscale(
        &self,
        (picture, media_type): (Vec<u8>, String),
    ) -> Result<Option<Vec<u8>>, SeeThroughError> {
        // A test's client asks nothing of the real Space.
        #[cfg(test)]
        if let Some(enlarged) = stand_in::upscaled(&self.token) {
            return Ok(Some(enlarged));
        } else if self.token.is_empty() {
            return Ok(None);
        }
        self.wait_until_running().await?;
        if !self.serves("upscale").await? {
            return Ok(None);
        }
        let name = format!("figure.{}", image_extension(&media_type).unwrap_or("png"));
        let picture = self.upload_file(picture, &name, &media_type).await?;
        let data = json!([
            { "path": picture, "orig_name": name, "meta": { "_type": "gradio.FileData" } },
        ]);
        let event_id = self.start("upscale", data).await?;
        let data = self
            .await_data("upscale", &event_id, UPSCALE_TIMEOUT)
            .await?;
        let file = output_file_at(&self.space, &data, 0)?;
        Ok(Some(
            self.download(file, "upscaled picture download", MAX_IMAGE_BYTES)
                .await?,
        ))
    }

    /// The Space's `figure_plan`: a standing figure's three tiles (head and
    /// chest as a bust, waist, legs) from its whole decomposition, and each
    /// tile's picture to decompose. None when the Space has no such endpoint
    /// or the head is big enough already.
    pub async fn figure_plan(
        &self,
        whole: Vec<u8>,
        (picture, media_type): (Vec<u8>, String),
    ) -> Result<Option<FigurePlan>, SeeThroughError> {
        validate_psd(&whole)?;
        self.wait_until_running().await?;
        if !self.serves("figure_plan").await? {
            return Ok(None);
        }
        let whole = self
            .upload_file(whole, "figure.psd", "image/vnd.adobe.photoshop")
            .await?;
        let name = format!("figure.{}", image_extension(&media_type).unwrap_or("png"));
        let picture = self.upload_file(picture, &name, &media_type).await?;
        let files = json!([
            { "path": whole, "orig_name": "figure.psd", "meta": { "_type": "gradio.FileData" } },
            { "path": picture, "orig_name": name, "meta": { "_type": "gradio.FileData" } },
        ]);
        let event_id = self.start("figure_plan", files).await?;
        let data = self
            .await_data("figure_plan", &event_id, REQUEST_TIMEOUT)
            .await?;
        let tiles = data
            .as_array()
            .and_then(|values| values.first())
            .and_then(|plan| plan.get("tiles"))
            .cloned()
            .unwrap_or(Value::Null);
        if tiles.is_null() {
            return Ok(None);
        }
        let tiles: FigureTiles = serde_json::from_value(tiles).map_err(|_| {
            SeeThroughError::InvalidOutput(
                "See-through returned an invalid figure plan".to_string(),
            )
        })?;
        let mut crops = Vec::with_capacity(3);
        for index in 1..=3 {
            let file = output_file_at(&self.space, &data, index)?;
            crops.push(
                self.download(file, "tile picture download", MAX_IMAGE_BYTES)
                    .await?,
            );
        }
        let crops: [Vec<u8>; 3] = crops.try_into().expect("three tiles");
        Ok(Some(FigurePlan { tiles, crops }))
    }

    /// The Space's `figure_stitch`: the figure's PSD at its picture's size,
    /// from its tiles' decompositions on its whole one.
    pub async fn figure_stitch(
        &self,
        (picture, media_type): (Vec<u8>, String),
        whole: Vec<u8>,
        tiles: [Vec<u8>; 3],
        plan: &FigureTiles,
    ) -> Result<Vec<u8>, SeeThroughError> {
        validate_psd(&whole)?;
        for tile in &tiles {
            validate_psd(tile)?;
        }
        self.wait_until_running().await?;
        let name = format!("figure.{}", image_extension(&media_type).unwrap_or("png"));
        let picture = self.upload_file(picture, &name, &media_type).await?;
        let mut files = vec![
            json!({ "path": picture, "orig_name": name, "meta": { "_type": "gradio.FileData" } }),
        ];
        for (label, psd) in ["figure", "upper", "middle", "lower"]
            .into_iter()
            .zip(std::iter::once(whole).chain(tiles))
        {
            let file = format!("{label}.psd");
            let path = self
                .upload_file(psd, &file, "image/vnd.adobe.photoshop")
                .await?;
            files.push(
                json!({ "path": path, "orig_name": file, "meta": { "_type": "gradio.FileData" } }),
            );
        }
        files.push(Value::String(
            serde_json::to_string(&json!({ "tiles": plan }))
                .map_err(|error| SeeThroughError::InvalidInput(error.to_string()))?,
        ));
        let event_id = self.start("figure_stitch", Value::Array(files)).await?;
        let data = self
            .await_data("figure_stitch", &event_id, REQUEST_TIMEOUT)
            .await?;
        let file = output_file_at(&self.space, &data, 0)?;
        self.download_psd(file).await
    }

    /// The Space's `figure_keys`: turn keys fitted on a standing figure's head
    /// framed as a bust (`figure_head`), placed on the figure's canvas to move
    /// the figure's own head parts.
    pub async fn figure_keys(
        &self,
        (picture, media_type): (Vec<u8>, String),
        figure: Vec<u8>,
        head_keyforms: Vec<u8>,
        crop_box: [i32; 4],
    ) -> Result<Vec<u8>, SeeThroughError> {
        validate_psd(&figure)?;
        self.wait_until_running().await?;
        let name = format!("figure.{}", image_extension(&media_type).unwrap_or("png"));
        let picture = self.upload_file(picture, &name, &media_type).await?;
        let figure = self
            .upload_file(figure, "figure.psd", "image/vnd.adobe.photoshop")
            .await?;
        let keys = self
            .upload_file(head_keyforms, "keyforms.json", "application/json")
            .await?;
        let [x0, y0, x1, y1] = crop_box;
        let data = json!([
            { "path": picture, "orig_name": name, "meta": { "_type": "gradio.FileData" } },
            { "path": figure, "orig_name": "figure.psd", "meta": { "_type": "gradio.FileData" } },
            { "path": keys, "orig_name": "keyforms.json", "meta": { "_type": "gradio.FileData" } },
            format!("{x0},{y0},{x1},{y1}"),
        ]);
        let event_id = self.start("figure_keys", data).await?;
        let data = self
            .await_data("figure_keys", &event_id, REQUEST_TIMEOUT)
            .await?;
        let keys = output_file_at(&self.space, &data, 0)?;
        let keyforms = self
            .download(keys, "keyforms download", MAX_KEYFORMS_JSON_BYTES)
            .await?;
        serde_json::from_slice::<Value>(&keyforms).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through returned invalid keyforms".to_string())
        })?;
        Ok(keyforms)
    }

    /// The Space's `figure_hair`: the figure's decomposition with its front
    /// and back hair taken from its head's (`head`, baked, front hair in
    /// locks), placed by the keys `figure_keys` placed. The keys were fitted
    /// on the head's hair, split as the head's decomposition split it.
    pub async fn figure_hair(
        &self,
        figure: Vec<u8>,
        head: Vec<u8>,
        placed_keyforms: Vec<u8>,
    ) -> Result<Vec<u8>, SeeThroughError> {
        validate_psd(&figure)?;
        validate_psd(&head)?;
        self.wait_until_running().await?;
        let file = |path: String, name: &str| json!({ "path": path, "orig_name": name, "meta": { "_type": "gradio.FileData" } });
        let figure = self
            .upload_file(figure, "figure.psd", "image/vnd.adobe.photoshop")
            .await?;
        let head = self
            .upload_file(head, "head.psd", "image/vnd.adobe.photoshop")
            .await?;
        let keys = self
            .upload_file(placed_keyforms, "keyforms.json", "application/json")
            .await?;
        let data = json!([
            file(figure, "figure.psd"),
            file(head, "head.psd"),
            file(keys, "keyforms.json"),
        ]);
        let event_id = self.start("figure_hair", data).await?;
        let data = self
            .await_data("figure_hair", &event_id, REQUEST_TIMEOUT)
            .await?;
        let file = output_file_at(&self.space, &data, 0)?;
        self.download_psd(file).await
    }

    /// A standing figure's body turn keys (`/body_keys`): its decomposition
    /// fitted onto decompositions of it drawn turned toward image right and
    /// left, placed on `picture`, the picture that decomposition was made of.
    /// JSON `{canvas, keyforms, drift, knees}`. `mode` "weight": the two are
    /// the figure's weight on its right and left leg instead.
    pub async fn body_keys(
        &self,
        (picture, media_type): (Vec<u8>, String),
        figure: Vec<u8>,
        turned: [Vec<u8>; 2],
        turned_pictures: [Vec<u8>; 2],
        mode: &str,
    ) -> Result<Vec<u8>, SeeThroughError> {
        validate_psd(&figure)?;
        for psd in &turned {
            validate_psd(psd)?;
        }
        self.wait_until_running().await?;
        let name = format!("figure.{}", image_extension(&media_type).unwrap_or("png"));
        let file = |path: String, name: &str| json!({ "path": path, "orig_name": name, "meta": { "_type": "gradio.FileData" } });
        let picture = self.upload_file(picture, &name, &media_type).await?;
        let figure = self
            .upload_file(figure, "figure.psd", "image/vnd.adobe.photoshop")
            .await?;
        let [right, left] = turned;
        let right = self
            .upload_file(right, "right.psd", "image/vnd.adobe.photoshop")
            .await?;
        let left = self
            .upload_file(left, "left.psd", "image/vnd.adobe.photoshop")
            .await?;
        let [right_png, left_png] = turned_pictures;
        let right_png = self
            .upload_file(right_png, "right.png", "image/png")
            .await?;
        let left_png = self.upload_file(left_png, "left.png", "image/png").await?;
        let data = json!([
            file(figure, "figure.psd"),
            file(right, "right.psd"),
            file(left, "left.psd"),
            file(right_png, "right.png"),
            file(left_png, "left.png"),
            file(picture, &name),
            mode,
        ]);
        let event_id = self.start("body_keys", data).await?;
        let data = self
            .await_data("body_keys", &event_id, KEYFORMS_TIMEOUT)
            .await?;
        let keys = output_file_at(&self.space, &data, 0)?;
        let keyforms = self
            .download(keys, "body keys download", MAX_KEYFORMS_JSON_BYTES)
            .await?;
        serde_json::from_slice::<Value>(&keyforms).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through returned invalid body keys".to_string())
        })?;
        Ok(keyforms)
    }

    /// Wakes the Space if it sleeps and waits while it builds or starts. A
    /// stage the Hub will not tell (a private Space this token cannot read)
    /// is left to the calls that follow.
    async fn wait_until_running(&self) -> Result<(), SeeThroughError> {
        #[cfg(test)]
        if stand_in::answers(&self.token) {
            return Err(SeeThroughError::SpaceUnavailable("a test's".to_string()));
        }
        let deadline = tokio::time::Instant::now() + WAKE_TIMEOUT;
        let mut woken = false;
        loop {
            let Some(stage) = self.stage().await else {
                return Ok(());
            };
            match readiness(&stage) {
                Readiness::Running => return Ok(()),
                Readiness::Unavailable => return Err(SeeThroughError::SpaceUnavailable(stage)),
                Readiness::Asleep if !woken => {
                    woken = true;
                    tracing::info!(space = self.space.name(), "waking the See-through Space");
                    // Any request to a sleeping Space starts it; the answer does not matter.
                    let _ = self
                        .authenticated(self.client.get(self.space.url("/")))
                        .timeout(Duration::from_secs(30))
                        .send()
                        .await;
                }
                Readiness::Asleep | Readiness::Starting => {}
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(SeeThroughError::Waking);
            }
            tokio::time::sleep(WAKE_POLL).await;
        }
    }

    async fn stage(&self) -> Option<String> {
        let response = self
            .authenticated(self.client.get(self.space.runtime_url()))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = crate::services::outbound_security::read_limited_body(
            response,
            MAX_CONTROL_RESPONSE_BYTES,
        )
        .await
        .ok()?;
        let runtime: Value = serde_json::from_slice(&body).ok()?;
        runtime
            .get("stage")
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    /// Whether the Space serves `decompose`, Myriad's canvas endpoint.
    async fn serves_canvas(&self) -> Result<bool, SeeThroughError> {
        self.serves("decompose").await
    }

    /// Whether the Space serves the named endpoint.
    async fn serves(&self, endpoint: &str) -> Result<bool, SeeThroughError> {
        let response = self
            .authenticated(self.client.get(self.space.url("/gradio_api/info")))
            .send()
            .await
            .map_err(transport_error)?;
        let body =
            successful_body(response, "endpoint listing", MAX_CONTROL_RESPONSE_BYTES).await?;
        let info: Value = serde_json::from_slice(&body).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through endpoint listing is invalid".to_string())
        })?;
        Ok(serves_endpoint(&info, endpoint))
    }

    async fn upload(
        &self,
        image: axum::body::Bytes,
        media_type: &str,
    ) -> Result<String, SeeThroughError> {
        let extension = image_extension(media_type).ok_or_else(|| {
            SeeThroughError::InvalidInput(
                "See-through accepts PNG, JPEG, or WebP portraits".to_string(),
            )
        })?;
        self.upload_named(image, &format!("character.{extension}"), media_type)
            .await
    }

    async fn upload_file(
        &self,
        bytes: Vec<u8>,
        name: &str,
        media_type: &str,
    ) -> Result<String, SeeThroughError> {
        self.upload_named(axum::body::Bytes::from(bytes), name, media_type)
            .await
    }

    /// The file's path on the Space: where the Space already has these bytes
    /// (it answered a call with them, or was sent them before) when it still
    /// does, else where this upload puts them.
    async fn upload_named(
        &self,
        bytes: axum::body::Bytes,
        name: &str,
        media_type: &str,
    ) -> Result<String, SeeThroughError> {
        let length = bytes.len() as u64;
        let key = self.file_key(bytes.clone(), name).await;
        if let Some(path) = self.on_space(key.as_ref(), name, length).await {
            return Ok(path);
        }
        // One upload at a time; a call that went first may have sent these bytes meanwhile.
        let _uploading = remote_files::uploading().lock().await;
        if let Some(path) = self.on_space(key.as_ref(), name, length).await {
            return Ok(path);
        }
        // Hand the shared buffer to the request body; no copy of the file.
        let part = multipart::Part::stream_with_length(reqwest::Body::from(bytes), length)
            .file_name(name.to_string())
            .mime_str(media_type)
            .map_err(|error| SeeThroughError::InvalidInput(error.to_string()))?;
        let response = self
            .authenticated(self.client.post(self.space.url("/gradio_api/upload")))
            .multipart(multipart::Form::new().part("files", part))
            .send()
            .await
            .map_err(transport_error)?;
        let body = successful_body(response, "upload", MAX_CONTROL_RESPONSE_BYTES).await?;
        let paths: Vec<String> = serde_json::from_slice(&body).map_err(|_| {
            SeeThroughError::InvalidOutput(
                "See-through upload returned an invalid response".to_string(),
            )
        })?;
        let path = paths.into_iter().next().ok_or_else(|| {
            SeeThroughError::InvalidOutput(
                "See-through upload did not return a file path".to_string(),
            )
        })?;
        validate_remote_temp_path(&path)?;
        if let Some(key) = key {
            self.files.remember(key, &path);
        }
        Ok(path)
    }

    /// Where the Space already has these bytes, when it still does; a path it
    /// no longer serves is forgotten.
    async fn on_space(&self, key: Option<&FileKey>, name: &str, length: u64) -> Option<String> {
        let key = key?;
        let path = self.files.path(key)?;
        if !self.still_there(&path, length).await {
            self.files.forget(key, &path);
            return None;
        }
        tracing::info!(
            space = self.space.name(),
            name,
            bytes = length,
            "already on the See-through Space; not uploaded"
        );
        Some(path)
    }

    /// What names these bytes on this Space; hashed off the async threads (a
    /// decomposition is tens of megabytes). None only if that task was lost:
    /// the file is then sent as if never seen.
    async fn file_key(&self, bytes: axum::body::Bytes, name: &str) -> Option<FileKey> {
        let space = self.space.name().to_string();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || FileKey::new(&space, &bytes, &name))
            .await
            .ok()
    }

    /// Whether the Space still serves `length` bytes at `path` (it loses its
    /// files when it restarts): one byte of it asked for. Anything but a clear
    /// yes, a failed request included, reads as gone, and the file is uploaded.
    async fn still_there(&self, path: &str, length: u64) -> bool {
        let Ok(url) = Url::parse(&self.space.url(&format!("/gradio_api/file={path}"))) else {
            return false;
        };
        if validate_output_url(&self.space, &url).is_err() {
            return false;
        }
        let response = self
            .authenticated(self.client.get(url))
            .header(reqwest::header::RANGE, "bytes=0-0")
            .timeout(FILE_PROBE_TIMEOUT)
            .send()
            .await;
        let Ok(response) = response else {
            return false;
        };
        let header = |name: reqwest::header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
        };
        // The body is left unread: a server that ignores the range would send the whole file.
        remote_files::found(
            response.status(),
            header(reqwest::header::CONTENT_RANGE),
            header(reqwest::header::CONTENT_LENGTH),
            length,
        )
    }

    /// The finished call's output values, waiting up to `timeout` for them.
    async fn await_data(
        &self,
        endpoint: &str,
        event_id: &str,
        timeout: Duration,
    ) -> Result<Value, SeeThroughError> {
        let response = self
            .authenticated(
                self.client.get(
                    self.space
                        .url(&format!("/gradio_api/call/{endpoint}/{event_id}")),
                ),
            )
            .timeout(timeout)
            .send()
            .await
            .map_err(transport_error)?;
        let body = successful_body(response, "event stream", MAX_CONTROL_RESPONSE_BYTES).await?;
        match parse_terminal_event(&body)? {
            TerminalEvent::Complete(data) => Ok(data),
            TerminalEvent::Error(message) => {
                tracing::warn!(endpoint, ?message, "See-through rejected a job");
                Err(SeeThroughError::Rejected(message))
            }
        }
    }

    /// A file a call answered with. Its bytes are then known to be on the
    /// Space at its path, so a later call is given them by that path.
    async fn download(
        &self,
        file: OutputFile,
        stage: &'static str,
        limit: usize,
    ) -> Result<Vec<u8>, SeeThroughError> {
        validate_output_url(&self.space, &file.url)?;
        let response = self
            .authenticated(self.client.get(file.url))
            .send()
            .await
            .map_err(transport_error)?;
        let bytes = axum::body::Bytes::from(successful_body(response, stage, limit).await?);
        if let Some(path) = file.path
            && let Some(key) = self.file_key(bytes.clone(), &path).await
        {
            self.files.remember(key, &path);
        }
        Ok(bytes.into())
    }

    async fn start(&self, endpoint: &str, data: Value) -> Result<String, SeeThroughError> {
        crate::services::rig_jobs::note_backend_call(crate::services::rig_jobs::Backend::Space);
        let response = self
            .authenticated(
                self.client
                    .post(self.space.url(&format!("/gradio_api/call/{endpoint}"))),
            )
            .json(&json!({ "data": data }))
            .send()
            .await
            .map_err(transport_error)?;
        let body = successful_body(response, "submission", MAX_CONTROL_RESPONSE_BYTES).await?;
        let response: EventCreated = serde_json::from_slice(&body).map_err(|_| {
            SeeThroughError::InvalidOutput(
                "See-through submission returned an invalid response".to_string(),
            )
        })?;
        validate_event_id(&response.event_id)?;
        Ok(response.event_id)
    }

    async fn download_psd(&self, file: OutputFile) -> Result<Vec<u8>, SeeThroughError> {
        let psd = self.download(file, "PSD download", MAX_PSD_BYTES).await?;
        validate_psd(&psd)?;
        Ok(psd)
    }
}

/// Turn keys measured on the Space, and the front decomposition they go with.
pub struct TurnKeyformsOutput {
    /// `{ canvas: [w, h], keyforms: { family: { plus, minus, up?, down? } }, fit, baked }`.
    pub keyforms: Vec<u8>,
    pub psd: Vec<u8>,
}

/// A standing figure's tiles, x0, y0, x1, y1 in its picture's pixels (may run past its edges).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FigureTiles {
    /// The head and chest framed as a bust: also the head keyed as one.
    pub upper: [i32; 4],
    pub middle: [i32; 4],
    pub lower: [i32; 4],
}

/// A standing figure's tiles and the pictures to decompose them from (PNG):
/// the upper one at a bust's size, the others as cut.
pub struct FigurePlan {
    pub tiles: FigureTiles,
    pub crops: [Vec<u8>; 3],
}

/// Which generated turns to draw again.
#[derive(Debug, Default, Deserialize)]
pub struct TurnedPicturesCheck {
    /// The sides ("plus", "minus", "up", "down") to draw again.
    #[serde(default)]
    pub bad: Vec<String>,
    /// Per side, how far a smooth warp of the front drawing stays from it (px).
    #[serde(default)]
    pub residual: std::collections::BTreeMap<String, f64>,
}

/// What `hair_fit` found of a turned decomposition's front hair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HairFit {
    /// The Space has no such endpoint.
    Unsupported,
    /// The mean distance (px) between the fitted front hair's outline and the
    /// turned one's; none when either has no front hair or none could be fitted.
    Outline(Option<f64>),
}

/// What `short_hair` makes of a decomposition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortHair {
    /// No long hair under the clothes, or the Space has no such endpoint.
    Clear,
    /// The decomposition without what it had.
    Without(Vec<u8>),
    /// A large piece is there that the Space does not tell from real hair.
    Untold,
}

/// The pixels a `short_hair` answer took and left:
/// `[{"taken": 257268, "left": 0}, file, ..]`, or `[{"taken": 0, "left": 0}, null, ..]`.
fn hair_taken(data: &Value) -> Result<(u64, u64), SeeThroughError> {
    let count = |name: &str| data.pointer(&format!("/0/{name}")).and_then(Value::as_u64);
    count("taken").zip(count("left")).ok_or_else(|| {
        SeeThroughError::InvalidOutput(
            "See-through returned an invalid short hair answer".to_string(),
        )
    })
}

/// The outline distance in a `hair_fit` answer: `{"fit": {"outline": 4.2, ..}}`, or `{"fit": null}`.
fn hair_fit_outline(data: &Value) -> Result<Option<f64>, SeeThroughError> {
    let invalid =
        || SeeThroughError::InvalidOutput("See-through returned an invalid hair fit".to_string());
    let fit = data
        .as_array()
        .and_then(|values| values.first())
        .and_then(|answer| answer.get("fit"))
        .ok_or_else(invalid)?;
    if fit.is_null() {
        return Ok(None);
    }
    fit.get("outline")
        .and_then(Value::as_f64)
        .map(Some)
        .ok_or_else(invalid)
}

/// What a turned drawing keeps of the front one (`judge_turn`).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TurnJudgement {
    /// Front hair area, turned over front.
    pub fringe: Option<f64>,
    /// Crown to chin, turned over front.
    pub head: Option<f64>,
    /// Share of the uncovered outfit that changed.
    pub body: Option<f64>,
    /// How open the eyes are, turned over front (a Space from before it
    /// measured them sends none).
    #[serde(default)]
    pub eyes: Option<f64>,
    /// What it fails: "fringe", "head", "body", "eyes"; and "expression",
    /// added by the site when a vision model sees the expression changed.
    /// Empty: fit it as drawn.
    #[serde(default)]
    pub faults: Vec<String>,
    /// How far past the bounds, to choose between two drawings of one side.
    #[serde(default)]
    pub badness: f64,
}

/// Whether the fit can key from a decomposition, and why not.
#[derive(Debug, Deserialize)]
pub struct DecompositionCheck {
    pub ok: bool,
    #[serde(default)]
    pub faults: Vec<String>,
    /// How far past its limits the decomposition is at worst: over 1 when faulty.
    #[serde(default)]
    pub badness: Option<f64>,
}

impl DecompositionCheck {
    fn unchecked() -> Self {
        Self {
            ok: true,
            faults: Vec::new(),
            badness: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct EventCreated {
    event_id: String,
}

enum TerminalEvent {
    Complete(Value),
    /// The Space's message, when the event carries one.
    Error(Option<String>),
}

fn image_extension(media_type: &str) -> Option<&'static str> {
    match media_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

fn validate_image(image: &[u8], media_type: &str) -> Result<(), SeeThroughError> {
    if image.is_empty() || image.len() > MAX_IMAGE_BYTES {
        return Err(SeeThroughError::InvalidInput(
            "Master portrait is empty or exceeds 32 MB".to_string(),
        ));
    }
    if !matches!(media_type, "image/png" | "image/jpeg" | "image/webp") {
        return Err(SeeThroughError::InvalidInput(
            "Master portrait must be PNG, JPEG, or WebP".to_string(),
        ));
    }
    Ok(())
}

fn validate_remote_temp_path(path: &str) -> Result<(), SeeThroughError> {
    let valid = path.starts_with("/tmp/gradio/")
        && path.len() <= 2048
        && !path.contains('\0')
        && !path.split('/').any(|component| component == "..");
    if valid {
        Ok(())
    } else {
        Err(SeeThroughError::InvalidOutput(
            "See-through upload returned an unsafe file path".to_string(),
        ))
    }
}

fn validate_event_id(event_id: &str) -> Result<(), SeeThroughError> {
    if !event_id.is_empty()
        && event_id.len() <= 128
        && event_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        Ok(())
    } else {
        Err(SeeThroughError::InvalidOutput(
            "See-through returned an invalid event id".to_string(),
        ))
    }
}

fn parse_terminal_event(body: &[u8]) -> Result<TerminalEvent, SeeThroughError> {
    let text = std::str::from_utf8(body).map_err(|_| {
        SeeThroughError::InvalidOutput("See-through event stream is not UTF-8".to_string())
    })?;
    let normalized = text.replace("\r\n", "\n");
    for block in normalized.split("\n\n") {
        let mut event = None;
        let mut data = Vec::new();
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event:") {
                event = Some(value.trim());
            } else if let Some(value) = line.strip_prefix("data:") {
                data.push(value.trim_start());
            }
        }
        match event {
            Some("complete") => {
                let value = serde_json::from_str(&data.join("\n")).map_err(|_| {
                    SeeThroughError::InvalidOutput(
                        "See-through completion payload is invalid".to_string(),
                    )
                })?;
                return Ok(TerminalEvent::Complete(value));
            }
            Some("error") => {
                let message = serde_json::from_str::<Value>(&data.join("\n"))
                    .ok()
                    .and_then(|value| match value {
                        Value::String(text) => Some(text),
                        Value::Null => None,
                        other => Some(other.to_string()),
                    })
                    .filter(|text| !text.trim().is_empty());
                return Ok(TerminalEvent::Error(message));
            }
            _ => {}
        }
    }
    Err(SeeThroughError::InvalidOutput(
        "See-through event stream ended without a result".to_string(),
    ))
}

/// Whether a Gradio `/gradio_api/info` listing names `endpoint`.
fn serves_endpoint(info: &Value, endpoint: &str) -> bool {
    info.get("named_endpoints")
        .and_then(Value::as_object)
        .is_some_and(|named| named.contains_key(&format!("/{endpoint}")))
}

/// A file a call answered with: where to download it, and its path on the
/// Space when the answer tells one (`path`, or else the URL's; none when the
/// two name different files).
#[derive(Debug)]
struct OutputFile {
    url: Url,
    path: Option<String>,
}

fn output_file_at(
    space: &Space,
    data: &Value,
    index: usize,
) -> Result<OutputFile, SeeThroughError> {
    let file = data
        .as_array()
        .and_then(|values| values.get(index))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SeeThroughError::InvalidOutput(
                "See-through result did not contain a PSD file".to_string(),
            )
        })?;
    let url = if let Some(url) = file.get("url").and_then(Value::as_str) {
        Url::parse(url).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through returned an invalid PSD URL".to_string())
        })?
    } else if let Some(path) = file.get("path").and_then(Value::as_str) {
        validate_remote_temp_path(path)?;
        Url::parse(&space.url(&format!("/gradio_api/file={path}"))).map_err(|_| {
            SeeThroughError::InvalidOutput("See-through returned an invalid PSD path".to_string())
        })?
    } else {
        return Err(SeeThroughError::InvalidOutput(
            "See-through result did not expose a PSD download".to_string(),
        ));
    };
    validate_output_url(space, &url)?;
    let told = file
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| validate_remote_temp_path(path).is_ok())
        .map(str::to_string);
    let path = match (told, remote_files::path_of_url(&url)) {
        // What is downloaded is the URL's file: a path naming another is not where its bytes are.
        (Some(told), Some(downloaded)) if told != downloaded => None,
        (told, downloaded) => told.or(downloaded),
    };
    Ok(OutputFile { url, path })
}

fn validate_output_url(space: &Space, url: &Url) -> Result<(), SeeThroughError> {
    let valid = url.scheme() == "https"
        && url.host_str() == space.base.host_str()
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/gradio_api/file=")
        && url.fragment().is_none();
    if valid {
        Ok(())
    } else {
        Err(SeeThroughError::InvalidOutput(
            "See-through returned an unsafe PSD download URL".to_string(),
        ))
    }
}

fn validate_psd(bytes: &[u8]) -> Result<(), SeeThroughError> {
    let valid =
        bytes.len() >= 26 && bytes.get(..4) == Some(b"8BPS") && bytes.get(4..6) == Some(&[0, 1]);
    if valid {
        Ok(())
    } else {
        Err(SeeThroughError::InvalidOutput(
            "See-through download is not a valid PSD document".to_string(),
        ))
    }
}

async fn successful_body(
    response: reqwest::Response,
    stage: &'static str,
    max_bytes: usize,
) -> Result<Vec<u8>, SeeThroughError> {
    let status = response.status();
    if !status.is_success() {
        return Err(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => SeeThroughError::Authentication,
            StatusCode::TOO_MANY_REQUESTS => SeeThroughError::Quota,
            _ => SeeThroughError::Upstream {
                stage,
                status: status.as_u16(),
            },
        });
    }
    crate::services::outbound_security::read_limited_body(response, max_bytes)
        .await
        .map_err(SeeThroughError::Transport)
}

fn transport_error(error: reqwest::Error) -> SeeThroughError {
    if error.is_timeout() {
        SeeThroughError::Timeout
    } else {
        SeeThroughError::Transport(error.to_string())
    }
}

/// What stands in for the Space in a test that has it enlarge a picture: the
/// clients of the test's own token are given the picture it set, and refused
/// everything else, with nothing sent.
#[cfg(test)]
pub(crate) mod stand_in {
    use std::{
        collections::HashMap,
        sync::{LazyLock, Mutex},
    };

    /// By token: the picture given, and how many times it was.
    static ENLARGED: LazyLock<Mutex<HashMap<String, (Vec<u8>, usize)>>> =
        LazyLock::new(Default::default);

    /// A token of this test's own, whose clients have any picture enlarged to `picture`.
    pub(crate) fn enlarging_to(picture: Vec<u8>) -> String {
        let token = format!("hf_{}", uuid::Uuid::new_v4().simple());
        ENLARGED.lock().unwrap().insert(token.clone(), (picture, 0));
        token
    }

    /// How many pictures the clients of `token` had enlarged.
    pub(crate) fn enlarged(token: &str) -> usize {
        ENLARGED.lock().unwrap()[token].1
    }

    pub(super) fn answers(token: &str) -> bool {
        ENLARGED.lock().unwrap().contains_key(token)
    }

    pub(super) fn upscaled(token: &str) -> Option<Vec<u8>> {
        let mut enlarged = ENLARGED.lock().unwrap();
        let (picture, times) = enlarged.get_mut(token)?;
        *times += 1;
        Some(picture.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The public demo Myriad's Space was copied from: square `inference` only.
    const PUBLIC_DEMO_SPACE: &str = "24yearsold/see-through-demo";

    #[test]
    fn validates_space_options_and_token_shape() {
        assert_eq!(DecomposeOptions::default().resolution, 1280);
        assert!(DecomposeOptions::default().validate().is_ok());
        assert!(
            DecomposeOptions {
                resolution: 800,
                ..DecomposeOptions::default()
            }
            .validate()
            .is_err()
        );
        assert!(validate_hf_token("hf_abcdefghijklmnopqrstuvwxyz").is_ok());
        assert!(validate_hf_token("secret").is_err());
        assert!(validate_hf_token("hf_has whitespace in it").is_err());
    }

    #[test]
    fn parses_gradio_complete_event_and_rejects_error_event() {
        let complete = br#"event: heartbeat
data: null

event: complete
data: [{"url":"https://24yearsold-see-through-demo.hf.space/gradio_api/file=/tmp/gradio/a/output.psd"}, {"value":[]}]

"#;
        let TerminalEvent::Complete(data) = parse_terminal_event(complete).unwrap() else {
            panic!("complete event expected")
        };
        let demo = Space::parse(PUBLIC_DEMO_SPACE).unwrap();
        let file = output_file_at(&demo, &data, 0).unwrap();
        assert_eq!(
            file.url.host_str(),
            Some("24yearsold-see-through-demo.hf.space")
        );
        // The answer gave no path: the URL tells where the file is on the Space.
        assert_eq!(file.path.as_deref(), Some("/tmp/gradio/a/output.psd"));

        assert!(matches!(
            parse_terminal_event(b"event: error\ndata: null\n\n").unwrap(),
            TerminalEvent::Error(None)
        ));
        assert!(matches!(
            parse_terminal_event(b"event: error\ndata: \"You have exceeded your GPU quota\"\n\n").unwrap(),
            TerminalEvent::Error(Some(message)) if message.contains("GPU quota")
        ));
    }

    #[test]
    fn output_download_is_pinned_to_the_space() {
        let demo = Space::parse(PUBLIC_DEMO_SPACE).unwrap();
        let malicious = json!([{
            "url": "https://attacker.example/gradio_api/file=/tmp/gradio/a/output.psd"
        }]);
        assert!(output_file_at(&demo, &malicious, 0).is_err());
        // Another Space's file is not this Space's output either.
        let other = json!([{
            "url": "https://somekawahitomi-see-through-demo.hf.space/gradio_api/file=/tmp/gradio/a/output.psd"
        }]);
        assert!(output_file_at(&demo, &other, 0).is_err());
        let own = Space::parse(DEFAULT_SPACE).unwrap();
        assert!(output_file_at(&own, &other, 0).is_ok());
        assert!(validate_remote_temp_path("/tmp/gradio/a/input.png").is_ok());
        assert!(validate_remote_temp_path("/tmp/gradio/../secret").is_err());
    }

    #[test]
    fn a_space_id_names_its_host() {
        let own = Space::parse(" SomekawaHitomi/see-through-demo ").unwrap();
        assert_eq!(own.name(), "SomekawaHitomi/see-through-demo");
        assert_eq!(
            own.url("/gradio_api/info"),
            "https://somekawahitomi-see-through-demo.hf.space/gradio_api/info"
        );
        assert_eq!(
            Space::parse("Some_One/see.through").unwrap().url(""),
            "https://some-one-see-through.hf.space"
        );
        for invalid in [
            "",
            "no-slash",
            "a/b/c",
            "owner/",
            "/name",
            "evil.com/x?y",
            "a/-b",
        ] {
            assert!(Space::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn the_canvas_endpoint_is_used_only_where_the_space_serves_it() {
        let demo = json!({ "named_endpoints": { "/inference": {} }, "unnamed_endpoints": {} });
        let own =
            json!({ "named_endpoints": { "/inference": {}, "/decompose": {}, "/refine": {} } });
        assert!(!serves_endpoint(&demo, "decompose"));
        assert!(serves_endpoint(&own, "decompose"));
        assert!(!serves_endpoint(&json!({}), "decompose"));
    }

    #[test]
    fn the_turned_pictures_check_reads_as_the_space_answers_it() {
        let answer = json!({
            "residual": { "plus": 4.3, "minus": 2.09, "up": 3.36, "down": 2.22 },
            "bad": ["plus"]
        });
        let check: TurnedPicturesCheck = serde_json::from_value(answer).unwrap();
        assert_eq!(check.bad, ["plus"]);
        assert_eq!(check.residual["minus"], 2.09);
        // A Space without the check finds none bad.
        assert!(TurnedPicturesCheck::default().bad.is_empty());
    }

    #[test]
    fn a_sleeping_space_is_woken_and_a_starting_one_waited_for() {
        assert_eq!(readiness("RUNNING"), Readiness::Running);
        assert_eq!(readiness("SLEEPING"), Readiness::Asleep);
        for starting in [
            "BUILDING",
            "RUNNING_BUILDING",
            "APP_STARTING",
            "RUNNING_APP_STARTING",
        ] {
            assert_eq!(readiness(starting), Readiness::Starting, "{starting}");
        }
        for broken in [
            "PAUSED",
            "BUILD_ERROR",
            "RUNTIME_ERROR",
            "CONFIG_ERROR",
            "NO_APP_FILE",
            "DELETING",
        ] {
            assert_eq!(readiness(broken), Readiness::Unavailable, "{broken}");
        }
        assert_eq!(
            Space::parse(DEFAULT_SPACE).unwrap().runtime_url(),
            "https://huggingface.co/api/spaces/SomekawaHitomi/see-through-demo/runtime"
        );
    }

    #[test]
    fn an_answered_file_is_known_by_its_path_on_the_space() {
        let own = Space::parse(DEFAULT_SPACE).unwrap();
        let host = "https://somekawahitomi-see-through-demo.hf.space";
        // The answer's own path first.
        let both = json!([{
            "path": "/tmp/gradio/a/output.psd",
            "url": format!("{host}/gradio_api/file=/tmp/gradio/a/output.psd")
        }]);
        let file = output_file_at(&own, &both, 0).unwrap();
        assert_eq!(file.path.as_deref(), Some("/tmp/gradio/a/output.psd"));
        // A path alone is also where it is downloaded from.
        let path_only = json!([{ "path": "/tmp/gradio/b/keyforms.json" }]);
        let file = output_file_at(&own, &path_only, 0).unwrap();
        assert_eq!(file.path.as_deref(), Some("/tmp/gradio/b/keyforms.json"));
        assert!(file.url.path().ends_with("/tmp/gradio/b/keyforms.json"));
        // A path outside Gradio's temporary files is not one to name later.
        let elsewhere = json!([{
            "path": "/home/user/app/output.psd",
            "url": format!("{host}/gradio_api/file=/home/user/app/output.psd")
        }]);
        let file = output_file_at(&own, &elsewhere, 0).unwrap();
        assert_eq!(file.path, None);
        // A path that is not the downloaded file's is not where the downloaded bytes are.
        let apart = json!([{
            "path": "/tmp/gradio/a/output.psd",
            "url": format!("{host}/gradio_api/file=/tmp/gradio/c/output.psd")
        }]);
        let file = output_file_at(&own, &apart, 0).unwrap();
        assert_eq!(file.path, None);
    }

    #[test]
    fn decompositions_share_six_places_and_the_fit_has_its_own() {
        let held: Vec<_> = (0..DECOMPOSE_AT_ONCE)
            .map(|_| decompose_permit().expect("a place is free"))
            .collect();
        // Full: the caller is told so and waits (decompose_waiting), as before with one place.
        assert!(matches!(decompose_permit(), Err(SeeThroughError::Busy)));
        // The fit is not behind the decompositions.
        assert!(fit_gate().try_acquire().is_ok());
        drop(held);
        assert!(decompose_permit().is_ok());
    }

    #[test]
    fn a_hair_fit_answer_tells_the_outline_or_that_there_is_none() {
        let fitted = json!([{ "fit": { "iou": 0.91, "outline": 4.25, "outline95": 11.0 } }]);
        assert_eq!(hair_fit_outline(&fitted).unwrap(), Some(4.25));
        // No front hair on either, or none could be fitted: an answer, not a failure.
        assert_eq!(hair_fit_outline(&json!([{ "fit": null }])).unwrap(), None);
        for incomplete in [
            json!([]),
            json!([{}]),
            json!([{ "fit": {} }]),
            json!([{ "fit": { "outline": "far" } }]),
            json!({ "fit": null }),
        ] {
            assert!(hair_fit_outline(&incomplete).is_err(), "{incomplete}");
        }
    }

    #[test]
    fn a_short_hair_answer_tells_what_was_taken_and_left() {
        let taken = json!([{ "taken": 257_268, "left": 0 }, { "path": "a.psd" }, {}]);
        assert_eq!(hair_taken(&taken).unwrap(), (257_268, 0));
        let none = json!([{ "taken": 0, "left": 9 }, null, {}]);
        assert_eq!(hair_taken(&none).unwrap(), (0, 9));
        for incomplete in [json!([]), json!([{ "taken": 1 }]), json!([{ "left": 0 }])] {
            assert!(hair_taken(&incomplete).is_err(), "{incomplete}");
        }
    }

    #[test]
    fn validates_psd_signature() {
        let mut bytes = vec![0_u8; 26];
        bytes[..6].copy_from_slice(b"8BPS\0\x01");
        assert!(validate_psd(&bytes).is_ok());
        assert!(validate_psd(b"not a psd").is_err());
    }
}
