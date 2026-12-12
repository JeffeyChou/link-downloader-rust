use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

pub const SCHEMA_VERSION: &str = "1";
pub const DEFAULT_BUDGET: u64 = 1 << 30;

/// Input to native HTTP transfer or output of an external source resolver.
/// URLs and credential headers stay in private state, never public probe output.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct Source {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}
impl Source {
    pub fn url(url: String) -> Self {
        Self {
            url,
            name: None,
            headers: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Probe {
    pub id: String,
    pub name: String,
    pub size: Option<u64>,
    pub range: bool,
    pub content_type: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    #[serde(default)]
    pub variants: Vec<Variant>,
    #[serde(default)]
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub preview: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Variant {
    pub id: String,
    pub label: String,
    pub extension: String,
    #[serde(default)]
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub size: Option<u64>,
    pub estimated: bool,
    pub audio_only: bool,
    /// Native site resolutions may be unverified, or be an original-only asset.
    /// Select an exact variant or the original preset to opt in.
    #[serde(default)]
    pub requires_explicit_quality: bool,
    pub native_http: bool,
    #[serde(default)]
    pub transport: String,
}
impl Variant {
    /// Resolution presets use the short side when both display dimensions are
    /// known, so portrait 720x1280 is 720p, not an over-1080p original.
    pub fn resolution(&self) -> Option<u64> {
        self.height.map(|h| self.width.map_or(h, |w| w.min(h)))
    }
    pub fn supported(&self) -> bool {
        self.native_http || self.transport == "hls"
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
}
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[derive(schemars::JsonSchema)]
pub enum Quality {
    #[default]
    Balanced,
    Small,
    Original,
    Audio,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(schemars::JsonSchema)]
pub struct Options {
    #[serde(default = "default_output")]
    pub output: PathBuf,
    #[serde(default = "default_budget")]
    #[schemars(range(min = 1))]
    pub max_bytes: u64,
    #[serde(default = "default_connections")]
    #[schemars(range(min = 1, max = 32))]
    pub connections: usize,
    #[serde(default)]
    pub allow_unknown: bool,
    #[serde(default)]
    pub quality: Quality,
    #[serde(default)]
    pub variant: Option<String>,
    /// Torrent file indices (probe entry IDs) to download; default all files.
    #[serde(default)]
    #[schemars(length(min = 1, max = 100000))]
    pub files: Option<Vec<usize>>,
}
fn default_output() -> PathBuf {
    PathBuf::from(".")
}
fn default_budget() -> u64 {
    DEFAULT_BUDGET
}
fn default_connections() -> usize {
    8
}
impl Default for Options {
    fn default() -> Self {
        Self {
            output: default_output(),
            max_bytes: default_budget(),
            connections: default_connections(),
            allow_unknown: false,
            quality: Quality::Balanced,
            variant: None,
            files: None,
        }
    }
}
impl Options {
    pub fn validate(&self) -> Result<(), Fault> {
        if !(1..=32).contains(&self.connections) || self.max_bytes == 0 {
            return Err(Fault::new(
                "INVALID_ARGUMENT",
                "policy",
                "connections must be 1..32 and max_bytes must be positive",
            ));
        }
        if self
            .files
            .as_ref()
            .is_some_and(|files| files.is_empty() || files.len() > 100_000)
        {
            return Err(Fault::new(
                "INVALID_ARGUMENT",
                "policy",
                "files must list 1..100000 torrent file indices",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Downloading,
    Paused,
    Failed,
    Finalizing,
    Completed,
}
impl Status {
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Failed => "failed",
            Self::Finalizing => "finalizing",
            Self::Completed => "completed",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub verification: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub probe_id: String,
    pub status: Status,
    pub path: PathBuf,
    pub options: Options,
    pub artifacts: Vec<Artifact>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub children: Vec<String>,
    #[serde(default)]
    pub input_count: Option<usize>,
}
#[derive(Clone, Debug)]
pub(crate) struct Segment {
    pub index: usize,
    pub start: u64,
    /// Exclusive end. None for a sequential source whose size is unknown.
    pub end: Option<u64>,
    pub done: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Attempt {
    pub component: String,
    pub outcome: String,
}
#[derive(Clone, Debug, Serialize)]
#[serde(transparent)]
pub struct Fault(Box<FaultDetails>);

#[derive(Clone, Debug, Serialize)]
pub struct FaultDetails {
    pub code: String,
    pub stage: String,
    pub message: String,
    pub cause_chain: Vec<String>,
    pub attempts: Vec<Attempt>,
    pub task_id: Option<String>,
    pub probe_id: Option<String>,
    pub batch_id: Option<String>,
    pub docs_refs: Vec<String>,
}
impl std::ops::Deref for Fault {
    type Target = FaultDetails;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for Fault {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Fault {
    pub fn new(code: &str, stage: &str, message: &str) -> Self {
        Self(Box::new(FaultDetails {
            code: code.into(),
            stage: stage.into(),
            message: message.into(),
            cause_chain: vec![],
            attempts: vec![],
            task_id: None,
            probe_id: None,
            batch_id: None,
            docs_refs: vec!["docs/rust-core.md".into()],
        }))
    }
    pub fn cause(mut self, cause: impl ToString) -> Self {
        self.cause_chain.push(cause.to_string());
        self
    }
    pub fn io(stage: &str, e: std::io::Error) -> Self {
        Self::new("IO_ERROR", stage, "Local filesystem operation failed").cause(e)
    }
    pub fn network(stage: &str, e: reqwest::Error) -> Self {
        use std::error::Error;
        let code = if e.is_redirect() {
            "REDIRECT_REJECTED"
        } else {
            "NETWORK_ERROR"
        };
        let e = e.without_url();
        let mut fault = Self::new(code, stage, "HTTP request failed").cause(&e);
        let mut cause = e.source();
        for _ in 0..5 {
            let Some(error) = cause else { break };
            fault.cause_chain.push(crate::process::diagnostic(
                error.to_string().as_bytes(),
                &[],
            ));
            cause = error.source();
        }
        fault
    }
    pub fn cancelled() -> Self {
        Self::new(
            "CANCELLED",
            "transfer",
            "Transfer cancelled; checkpoints retained",
        )
    }
    pub fn blocked(&self) -> bool {
        matches!(
            self.code.as_str(),
            "BUSY"
                | "BUDGET_EXCEEDED"
                | "SIZE_UNKNOWN"
                | "NEEDS_EXTRACTOR"
                | "NOT_IMPLEMENTED"
                | "OUTPUT_EXISTS"
                | "DEPENDENCY_MISSING"
                | "SELECTION_REQUIRED"
                | "UNSUPPORTED_TRANSPORT"
                | "NO_SUITABLE_VARIANT"
                | "EXTRACTOR_HEADER_SCOPE"
                | "AUTH_REQUIRED"
                | "ACCOUNT_UNAVAILABLE"
                | "ACCOUNT_ALREADY_STORED"
                | "PASSWORD_REQUIRED"
                | "SAVE_CONSENT_REQUIRED"
                | "TRAFFIC_QUOTA"
                | "QR_UNAVAILABLE"
                | "COOKIE_SCOPE"
                | "RATE_LIMITED"
                | "SITE_CHALLENGE"
                | "URL_UNSUPPORTED"
                | "NOTE_UNAVAILABLE"
                | "CONTENT_UNAVAILABLE"
                | "NO_MEDIA"
                | "SOURCE_UNVERIFIABLE"
                | "REDIRECT_REJECTED"
                | "QUEUE_FULL"
                | "IDEMPOTENCY_CONFLICT"
        )
    }
}
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Fault {}
