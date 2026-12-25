//! Shared types for developer cleanup scanning, sizing, and Trash actions.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::platform;
use crate::scan::TrashOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DevGroup {
    TempFiles,
    Projects,
    PackageCaches,
    AiTools,
    Docker,
}

impl DevGroup {
    pub const ALL: [Self; 5] = [
        Self::TempFiles,
        Self::Projects,
        Self::PackageCaches,
        Self::AiTools,
        Self::Docker,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::TempFiles => "temp",
            Self::Projects => "projects",
            Self::PackageCaches => "caches",
            Self::AiTools => "ai_tools",
            Self::Docker => "docker",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TempFiles => "Temp files",
            Self::Projects => "Projects",
            Self::PackageCaches => "Package caches",
            Self::AiTools => "AI tools",
            Self::Docker => "Docker",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DevSafety {
    Safe,
    Review,
    Command,
    InUse,
    Keep,
}

impl DevSafety {
    pub fn selectable(self) -> bool {
        matches!(self, Self::Safe | Self::Review)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Safe => "Safe",
            Self::Review => "Review",
            Self::Command => "Command",
            Self::InUse => "In use",
            Self::Keep => "Keep",
        }
    }

    pub fn verdict_slug(self) -> &'static str {
        match self {
            Self::Safe => "safe",
            Self::Review => "review",
            Self::Command => "command",
            Self::InUse => "in_use",
            Self::Keep => "keep",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReclaimableSize {
    Measuring,
    AtLeast(u64),
    UpTo(u64),
    NotApplicable,
}

impl ReclaimableSize {
    pub fn conservative_bytes(self) -> Option<u64> {
        match self {
            Self::AtLeast(n) | Self::UpTo(n) => Some(n),
            Self::Measuring | Self::NotApplicable => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevItemKind {
    ClaudeTempSession { session_id: String },
    TempEntry,
    ProjectArtifact,
    PackageCache,
    AiToolCache,
    AiToolHistory,
    AiToolKeep,
    GitWorktree,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_exists: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default)]
    pub in_use: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_into: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_gone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rebuildable_bytes: Option<u64>,
    #[serde(default)]
    pub original_file_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub safe_parts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathExplanation {
    pub path: String,
    pub exists: bool,
    pub verdict: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_exists: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    pub in_use: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_into: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_gone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allocated_bytes: Option<u64>,
    pub rebuildable_bytes: u64,
    pub original_file_count: usize,
    pub reasons: Vec<String>,
    pub safe_parts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevItem {
    pub id: String,
    pub group: DevGroup,
    pub kind: DevItemKind,
    pub title: String,
    pub subtitle: String,
    pub explanation: String,
    pub path: Option<String>,
    pub safety: DevSafety,
    pub command: Option<String>,
    pub allocated_bytes: Option<u64>,
    pub reclaimable: ReclaimableSize,
    pub modified: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<DevEvidence>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DevScanEvent {
    Discovered {
        items: Vec<DevItem>,
    },
    Sized {
        id: String,
        allocated_bytes: u64,
        reclaimable: ReclaimableSize,
    },
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevScanConfig {
    pub extra_project_roots: Vec<PathBuf>,
    pub old_session_days: u64,
    pub temp_min_bytes: u64,
}

impl Default for DevScanConfig {
    fn default() -> Self {
        Self {
            extra_project_roots: Vec::new(),
            old_session_days: 30,
            temp_min_bytes: 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DevEnv {
    pub home: Option<PathBuf>,
    pub temp_dir: Option<PathBuf>,
    pub shared_tmp: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
    pub claude_tmp_dir: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub pi_dir: Option<PathBuf>,
    pub xdg_cache_home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub uid: Option<u32>,
    pub now_secs: u64,
}

impl DevEnv {
    pub fn current() -> Self {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        #[cfg(target_os = "macos")]
        let shared_tmp = {
            let private = PathBuf::from("/private/tmp");
            if private.exists() {
                Some(private)
            } else {
                let tmp = PathBuf::from("/tmp");
                tmp.exists().then_some(tmp)
            }
        };
        #[cfg(not(target_os = "macos"))]
        let shared_tmp = None;

        #[cfg(unix)]
        // SAFETY: `getuid` has no preconditions and cannot fail.
        let uid = Some(unsafe { libc::getuid() });
        #[cfg(not(unix))]
        let uid = None;

        Self {
            home: platform::home_dir(),
            temp_dir: Some(std::env::temp_dir()),
            shared_tmp,
            claude_config_dir: env_path("CLAUDE_CONFIG_DIR"),
            claude_tmp_dir: env_path("CLAUDE_CODE_TMPDIR"),
            codex_home: env_path("CODEX_HOME"),
            pi_dir: env_path("PI_CODING_AGENT_DIR"),
            xdg_cache_home: env_path("XDG_CACHE_HOME"),
            xdg_data_home: env_path("XDG_DATA_HOME"),
            local_app_data: env_path("LOCALAPPDATA"),
            uid,
            now_secs,
        }
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevTrashRequest {
    pub id: String,
    pub path: String,
    pub kind: DevItemKind,
}

#[derive(Clone, Debug)]
pub struct DevTrashOutcome {
    pub id: String,
    pub path: String,
    pub result: Result<TrashOutcome, String>,
}

impl PartialEq for DevTrashOutcome {
    fn eq(&self, other: &Self) -> bool {
        let result_eq = match (&self.result, &other.result) {
            (Ok(a), Ok(b)) => {
                a.original_path == b.original_path
                    && a.trash_path == b.trash_path
                    && a.freed_bytes == b.freed_bytes
                    && a.put_back == b.put_back
            }
            (Err(a), Err(b)) => a == b,
            _ => false,
        };
        self.id == other.id && self.path == other.path && result_eq
    }
}

impl Eq for DevTrashOutcome {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevScanSnapshot {
    pub items: Vec<DevItem>,
    pub scanned_at: u64,
}
