//! Docker daemon detection, read-only usage inspection, and guarded item removal.

use std::collections::HashSet;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::types::DevSafety;
use crate::platform;

const CONTEXT_TIMEOUT: Duration = Duration::from_secs(5);
const INFO_TIMEOUT: Duration = Duration::from_secs(5);
const DF_TIMEOUT: Duration = Duration::from_secs(15);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(120);
/// How long to keep reading a finished CLI's pipes if a helper process still holds them.
const PIPE_GRACE: Duration = Duration::from_secs(2);
const MAX_PROMPT_ITEMS: usize = 15;
const REMOVE_TIMED_OUT: &str = "Docker did not answer in time; check again.";
const CHECK_TIMED_OUT: &str = "Docker did not answer in time, so nothing was removed; check again.";

static LATEST_DOCKER_SCAN: Mutex<Option<DockerSnapshot>> = Mutex::new(None);
/// The local endpoint the latest inspection listed. Only items on it may be removed.
static SCANNED_HOST: Mutex<Option<String>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DockerSection {
    Images,
    BuildCache,
    Containers,
    Volumes,
}

impl DockerSection {
    pub const ALL: [Self; 4] = [
        Self::Images,
        Self::BuildCache,
        Self::Containers,
        Self::Volumes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Images => "Images",
            Self::BuildCache => "Build cache",
            Self::Containers => "Containers",
            Self::Volumes => "Volumes",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockerItemKind {
    /// An image removed by ID. Refused if the ID has gained a tag since the scan.
    Image {
        id: String,
    },
    /// One `repo:tag` of an image. Refused if the tag no longer points at `id`.
    TaggedImage {
        id: String,
        reference: String,
    },
    UntaggedImages {
        ids: Vec<String>,
    },
    BuildCache,
    Container {
        id: String,
    },
    Volume {
        name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerItem {
    pub id: String,
    pub section: DockerSection,
    pub kind: DockerItemKind,
    pub title: String,
    pub subtitle: String,
    pub explanation: String,
    pub reference: Option<String>,
    pub safety: DevSafety,
    pub allocated_bytes: Option<u64>,
    pub reclaimable_bytes: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockerState {
    NotInstalled {
        disk_image_bytes: Option<u64>,
        disk_image_path: Option<String>,
    },
    Stopped {
        disk_image_bytes: Option<u64>,
        disk_image_path: Option<String>,
    },
    RemoteContext {
        context: String,
        host: String,
        disk_image_bytes: Option<u64>,
        disk_image_path: Option<String>,
    },
    Running {
        disk_image_bytes: Option<u64>,
        disk_image_path: Option<String>,
        items: Vec<DockerItem>,
    },
    Error {
        message: String,
        disk_image_bytes: Option<u64>,
        disk_image_path: Option<String>,
    },
}

impl DockerState {
    pub fn disk_image_bytes(&self) -> Option<u64> {
        match self {
            Self::NotInstalled {
                disk_image_bytes, ..
            }
            | Self::Stopped {
                disk_image_bytes, ..
            }
            | Self::RemoteContext {
                disk_image_bytes, ..
            }
            | Self::Running {
                disk_image_bytes, ..
            }
            | Self::Error {
                disk_image_bytes, ..
            } => *disk_image_bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerSnapshot {
    pub state: DockerState,
    pub scanned_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerRemoveRequest {
    pub id: String,
    pub kind: DockerItemKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerRemoveOutcome {
    pub id: String,
    pub result: Result<(), String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerRemoveBatchResult {
    pub outcomes: Vec<DockerRemoveOutcome>,
    pub disk_image_before: Option<u64>,
    pub disk_image_after: Option<u64>,
}

/// Return the snapshot from the most recently completed Docker inspection.
pub fn latest_docker_snapshot() -> Option<DockerSnapshot> {
    LATEST_DOCKER_SCAN
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
}

/// Format a concise plain-text Docker summary for the AI Advisor prompt.
pub fn format_docker_prompt_summary(snapshot: &DockerSnapshot) -> String {
    let mut lines = Vec::new();
    let disk = snapshot
        .state
        .disk_image_bytes()
        .map(human_bytes)
        .unwrap_or_else(|| "unknown".to_string());

    match &snapshot.state {
        DockerState::NotInstalled { .. } => {
            lines.push(format!(
                "Docker: not installed (disk image on disk: {disk})."
            ));
        }
        DockerState::Stopped { .. } => {
            lines.push(format!(
                "Docker: stopped (disk image on disk: {disk}). Do not run docker commands; the user can start Docker Desktop to inspect images, build cache, containers, and volumes."
            ));
        }
        DockerState::RemoteContext { context, host, .. } => {
            lines.push(format!(
                "Docker: remote context '{context}' ({host}) skipped for safety (local disk image on disk: {disk})."
            ));
        }
        DockerState::Error { message, .. } => {
            lines.push(format!(
                "Docker: inspection failed ({message}; disk image on disk: {disk})."
            ));
        }
        DockerState::Running { items, .. } => {
            lines.push(format!(
                "Docker: running (disk image on disk: {disk}; {} items inspected).",
                items.len()
            ));
            let mut ranked: Vec<&DockerItem> = items.iter().collect();
            ranked.sort_by(|a, b| {
                b.allocated_bytes
                    .unwrap_or(0)
                    .cmp(&a.allocated_bytes.unwrap_or(0))
                    .then_with(|| a.title.cmp(&b.title))
            });
            for item in ranked.into_iter().take(MAX_PROMPT_ITEMS) {
                let size = item
                    .allocated_bytes
                    .map(human_bytes)
                    .unwrap_or_else(|| "unknown".to_string());
                let reclaim = match item.reclaimable_bytes {
                    Some(bytes) if bytes > 0 => format!(", reclaimable {}", human_bytes(bytes)),
                    _ => String::new(),
                };
                lines.push(format!(
                    "- [{} | {}] {} ({size}{reclaim})",
                    item.section.label(),
                    item.safety.label(),
                    item.title
                ));
            }
            if items.len() > MAX_PROMPT_ITEMS {
                lines.push(format!(
                    "- ... and {} more Docker items.",
                    items.len() - MAX_PROMPT_ITEMS
                ));
            }
        }
    }

    lines.push(
        "Do NOT run any docker commands yourself; direct the user to the Docker section of the app for cleanup."
            .to_string(),
    );
    lines.join("\n")
}

/// Inspect local Docker disk usage without auto-starting Docker Desktop.
pub fn inspect_docker() -> DockerSnapshot {
    let disk_image = find_docker_disk_image();
    let disk_image_bytes = disk_image.as_ref().map(|(bytes, _)| *bytes);
    let disk_image_path = disk_image.map(|(_, path)| path);

    let mut scanned_host = None;
    let state = inspect_docker_state(disk_image_bytes, disk_image_path, &mut scanned_host);
    *SCANNED_HOST.lock().unwrap_or_else(|err| err.into_inner()) = scanned_host;
    let snapshot = DockerSnapshot {
        state,
        scanned_at: now_secs(),
    };

    let mut guard = LATEST_DOCKER_SCAN
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    *guard = Some(snapshot.clone());
    snapshot
}

fn inspect_docker_state(
    disk_image_bytes: Option<u64>,
    disk_image_path: Option<String>,
    scanned_host: &mut Option<String>,
) -> DockerState {
    let Some(docker_bin) = find_docker_binary() else {
        return DockerState::NotInstalled {
            disk_image_bytes,
            disk_image_path,
        };
    };

    inspect_docker_state_with(
        env::var_os("DOCKER_HOST"),
        default_local_host(),
        disk_image_bytes,
        disk_image_path,
        scanned_host,
        |args, timeout| run_command_with_timeout(&docker_bin, args, timeout),
    )
}

fn inspect_docker_state_with(
    docker_host: Option<OsString>,
    default_host: Option<&str>,
    disk_image_bytes: Option<u64>,
    disk_image_path: Option<String>,
    scanned_host: &mut Option<String>,
    mut run: impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> DockerState {
    let host = match resolve_endpoint(docker_host, default_host, &mut run) {
        DockerEndpoint::Local(host) => host,
        DockerEndpoint::Remote { context, host } => {
            return DockerState::RemoteContext {
                context,
                host,
                disk_image_bytes,
                disk_image_path,
            };
        }
        DockerEndpoint::Unknown(reason) => {
            return DockerState::Error {
                message: format!(
                    "Could not confirm that Docker is on this computer, so nothing was inspected: {reason}"
                ),
                disk_image_bytes,
                disk_image_path,
            };
        }
    };

    *scanned_host = Some(host.clone());

    let info = run(
        &pinned(&host, &["info", "--format", "{{.ServerVersion}}"]),
        INFO_TIMEOUT,
    );
    if !matches!(info, Ok(ref out) if out.success) {
        return DockerState::Stopped {
            disk_image_bytes,
            disk_image_path,
        };
    }

    let df = run_step(
        &mut run,
        &pinned(&host, &["system", "df", "-v", "--format", "{{json .}}"]),
        DF_TIMEOUT,
    )
    .map_err(|err| err.to_string())
    .and_then(|stdout| parse_docker_system_df_v(&stdout));

    match df {
        Ok(mut items) => {
            if items
                .iter()
                .any(|item| matches!(item.kind, DockerItemKind::TaggedImage { .. }))
            {
                let listing = run_step(
                    &mut run,
                    &pinned(
                        &host,
                        &[
                            "image",
                            "ls",
                            "--no-trunc",
                            "--format",
                            "{{.ID}}\t{{.Repository}}:{{.Tag}}",
                        ],
                    ),
                    DF_TIMEOUT,
                );
                account_for_shared_tags(&mut items, listing.ok().as_deref());
            }
            DockerState::Running {
                disk_image_bytes,
                disk_image_path,
                items,
            }
        }
        Err(message) => DockerState::Error {
            message,
            disk_image_bytes,
            disk_image_path,
        },
    }
}

/// Removing one of several tags frees nothing, so say so. `listing` holds one
/// `<id>\t<repo>:<tag>` line per tag; without it the freed amount is unknown.
fn account_for_shared_tags(items: &mut [DockerItem], listing: Option<&str>) {
    let scanned: Vec<(String, String)> = items
        .iter()
        .filter_map(|item| match &item.kind {
            DockerItemKind::TaggedImage { id, reference } => Some((id.clone(), reference.clone())),
            _ => None,
        })
        .collect();

    for item in items.iter_mut() {
        let DockerItemKind::TaggedImage { id, .. } = &item.kind else {
            continue;
        };
        let mut tags: HashSet<&str> = scanned
            .iter()
            .filter(|(other, _)| other == id)
            .map(|(_, reference)| reference.as_str())
            .collect();
        for (other, reference) in listing
            .unwrap_or("")
            .lines()
            .filter_map(|line| line.trim().split_once('\t'))
        {
            if same_image_id(id, other) && !reference.contains("<none>") {
                tags.insert(reference);
            }
        }
        let count = tags.len();
        if count > 1 {
            item.reclaimable_bytes = Some(0);
            item.explanation = format!(
                "This image has {count} tags. Removing this one only removes the name; no space is freed until every tag is removed. {}",
                item.explanation
            );
        } else if listing.is_none() {
            item.reclaimable_bytes = None;
        }
    }
}

/// Where Docker commands would go.
#[derive(Debug, PartialEq, Eq)]
enum DockerEndpoint {
    /// A verified `unix://` or local `npipe://` host.
    Local(String),
    Remote {
        context: String,
        host: String,
    },
    Unknown(String),
}

fn resolve_endpoint(
    docker_host: Option<OsString>,
    default_host: Option<&str>,
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> DockerEndpoint {
    // DOCKER_HOST overrides any context, exactly as in the CLI.
    if let Some(value) = docker_host {
        let Some(value) = value.to_str() else {
            return DockerEndpoint::Unknown("DOCKER_HOST is not valid text.".to_string());
        };
        if !value.trim().is_empty() {
            return classify_host("DOCKER_HOST", value.trim(), None);
        }
    }

    let args = [
        "context",
        "inspect",
        "--format",
        "{{.Name}}\t{{.Endpoints.docker.Host}}",
    ]
    .map(str::to_string);
    match run_step(run, &args, CONTEXT_TIMEOUT) {
        Ok(stdout) => match parse_docker_context(&stdout) {
            Some((context, host)) => classify_host(&context, &host, default_host),
            None => DockerEndpoint::Unknown("the Docker context could not be read.".to_string()),
        },
        Err(err) => DockerEndpoint::Unknown(format!("docker context inspect failed: {err}")),
    }
}

fn classify_host(context: &str, host: &str, default_host: Option<&str>) -> DockerEndpoint {
    if host.is_empty() {
        return match default_host {
            Some(default) if context == "default" => DockerEndpoint::Local(default.to_string()),
            _ => DockerEndpoint::Unknown(format!("context '{context}' has no host.")),
        };
    }
    if is_local_docker_host(host) {
        return DockerEndpoint::Local(host.to_string());
    }
    let lower = host.to_ascii_lowercase();
    if lower.contains("://") && !lower.starts_with("unix://") && !host.chars().any(char::is_control)
    {
        DockerEndpoint::Remote {
            context: context.to_string(),
            host: host.to_string(),
        }
    } else {
        DockerEndpoint::Unknown(format!("context '{context}' has an unrecognised host."))
    }
}

/// The CLI's built-in endpoint, if it is there to be used.
fn default_local_host() -> Option<&'static str> {
    #[cfg(windows)]
    {
        Some("npipe:////./pipe/docker_engine")
    }
    #[cfg(not(windows))]
    {
        Path::new("/var/run/docker.sock")
            .exists()
            .then_some("unix:///var/run/docker.sock")
    }
}

/// Prefix `args` with the verified endpoint so a context change cannot redirect them.
fn pinned(host: &str, args: &[&str]) -> Vec<String> {
    ["--host", host]
        .iter()
        .chain(args)
        .map(ToString::to_string)
        .collect()
}

/// Run a command and return its stdout, treating a non-zero exit as a failure.
fn run_step(
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
    args: &[String],
    timeout: Duration,
) -> Result<String, CommandError> {
    let out = run(args, timeout)?;
    if out.success {
        return Ok(out.stdout);
    }
    let detail = [out.stderr.trim(), out.stdout.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("docker {} failed.", args.join(" ")));
    Err(CommandError::Failed(detail))
}

/// Remove the requested Docker items using targeted, non-forced CLI commands.
pub fn remove_docker_items(requests: &[DockerRemoveRequest]) -> DockerRemoveBatchResult {
    let disk_image_before = find_docker_disk_image().map(|(bytes, _)| bytes);

    let Some(docker_bin) = find_docker_binary() else {
        return DockerRemoveBatchResult {
            outcomes: refuse_all(requests, "Docker CLI is not installed."),
            disk_image_before,
            disk_image_after: disk_image_before,
        };
    };

    let scanned_host = SCANNED_HOST
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone();
    let batch = remove_docker_items_with(
        requests,
        scanned_host.as_deref(),
        env::var_os("DOCKER_HOST"),
        default_local_host(),
        disk_image_before,
        || find_docker_disk_image().map(|(bytes, _)| bytes),
        |args, timeout| run_command_with_timeout(&docker_bin, args, timeout),
    );

    prune_removed_from_snapshot(&batch.outcomes, batch.disk_image_after);
    batch
}

fn refuse_all(requests: &[DockerRemoveRequest], message: &str) -> Vec<DockerRemoveOutcome> {
    requests
        .iter()
        .map(|req| DockerRemoveOutcome {
            id: req.id.clone(),
            result: Err(message.to_string()),
        })
        .collect()
}

fn remove_docker_items_with(
    requests: &[DockerRemoveRequest],
    scanned_host: Option<&str>,
    docker_host: Option<OsString>,
    default_host: Option<&str>,
    disk_image_before: Option<u64>,
    measure_after: impl FnOnce() -> Option<u64>,
    mut run: impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> DockerRemoveBatchResult {
    let refusal = match resolve_endpoint(docker_host, default_host, &mut run) {
        DockerEndpoint::Local(host) if scanned_host == Some(host.as_str()) => Ok(host),
        DockerEndpoint::Local(_) => Err(
            "Docker now points to a different engine than the one scanned; scan again.".to_string(),
        ),
        DockerEndpoint::Remote { context, host } => Err(format!(
            "Refusing to remove Docker items on remote context '{context}' ({host})."
        )),
        DockerEndpoint::Unknown(reason) => Err(format!(
            "Refusing to remove Docker items: could not confirm Docker is on this computer ({reason})"
        )),
    };
    let host = match refusal {
        Ok(host) => host,
        Err(message) => {
            return DockerRemoveBatchResult {
                outcomes: refuse_all(requests, &message),
                disk_image_before,
                disk_image_after: disk_image_before,
            };
        }
    };

    let outcomes = requests
        .iter()
        .map(|req| DockerRemoveOutcome {
            id: req.id.clone(),
            result: remove_one(&host, &req.kind, &mut run),
        })
        .collect();

    DockerRemoveBatchResult {
        outcomes,
        disk_image_before,
        disk_image_after: measure_after(),
    }
}

enum RemoveError {
    /// The object no longer exists.
    Gone(String),
    Failed(String),
    TimedOut(&'static str),
}

impl RemoveError {
    fn message(self) -> String {
        match self {
            Self::Gone(message) | Self::Failed(message) => message,
            Self::TimedOut(message) => message.to_string(),
        }
    }
}

/// Refuse values the CLI could read as an option or as several arguments.
fn check_argument(value: &str) -> Result<(), RemoveError> {
    let unsafe_value = value.is_empty()
        || value.starts_with('-')
        || value.chars().any(|c| c.is_whitespace() || c.is_control());
    if unsafe_value {
        Err(RemoveError::Failed(
            "Refusing an invalid Docker ID or name; scan again.".to_string(),
        ))
    } else {
        Ok(())
    }
}

fn verify_step(
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
    args: &[String],
) -> Result<String, RemoveError> {
    run_step(run, args, CONTEXT_TIMEOUT).map_err(|err| match err {
        CommandError::TimedOut(_) => RemoveError::TimedOut(CHECK_TIMED_OUT),
        CommandError::Failed(message) if message.to_ascii_lowercase().contains("no such image") => {
            RemoveError::Gone(message)
        }
        CommandError::Failed(message) => RemoveError::Failed(message),
    })
}

fn removal_step(
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
    args: &[String],
) -> Result<(), RemoveError> {
    match run_step(run, args, REMOVE_TIMEOUT) {
        Ok(_) => Ok(()),
        Err(CommandError::TimedOut(_)) => Err(RemoveError::TimedOut(REMOVE_TIMED_OUT)),
        Err(CommandError::Failed(message)) => Err(RemoveError::Failed(message)),
    }
}

/// `image rm <ID>` deletes an image that has a single tag, so check it still has none.
fn remove_untagged_image(
    host: &str,
    id: &str,
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> Result<(), RemoveError> {
    check_argument(id)?;
    let tags = verify_step(
        run,
        &pinned(
            host,
            &["image", "inspect", "--format", "{{json .RepoTags}}", id],
        ),
    )?;
    match serde_json::from_str::<Option<Vec<String>>>(tags.trim()) {
        Ok(tags) if tags.as_ref().is_none_or(Vec::is_empty) => {
            removal_step(run, &pinned(host, &["image", "rm", id]))
        }
        Ok(_) => Err(RemoveError::Failed(
            "This image has been tagged since the scan; scan again.".to_string(),
        )),
        Err(_) => Err(RemoveError::Failed(
            "Could not check this image's tags, so it was not removed.".to_string(),
        )),
    }
}

fn remove_tagged_image(
    host: &str,
    id: &str,
    reference: &str,
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> Result<(), RemoveError> {
    check_argument(id)?;
    check_argument(reference)?;
    let current = verify_step(
        run,
        &pinned(
            host,
            &["image", "inspect", "--format", "{{.Id}}", reference],
        ),
    )?;
    if !same_image_id(id, current.trim()) {
        return Err(RemoveError::Failed(
            "This tag now points to a different image; scan again.".to_string(),
        ));
    }
    removal_step(run, &pinned(host, &["image", "rm", reference]))
}

/// Compare a scanned (usually 12-character) image ID with a full `sha256:` one.
fn same_image_id(scanned: &str, full: &str) -> bool {
    let strip = |id: &str| {
        id.trim()
            .strip_prefix("sha256:")
            .unwrap_or(id.trim())
            .to_string()
    };
    let (scanned, full) = (strip(scanned), strip(full));
    !scanned.is_empty() && (scanned == full || (scanned.len() >= 12 && full.starts_with(&scanned)))
}

fn remove_one(
    host: &str,
    kind: &DockerItemKind,
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> Result<(), String> {
    let result = match kind {
        DockerItemKind::Image { id } => remove_untagged_image(host, id, run),
        DockerItemKind::TaggedImage { id, reference } => {
            remove_tagged_image(host, id, reference, run)
        }
        DockerItemKind::UntaggedImages { ids } => return remove_untagged_batch(host, ids, run),
        DockerItemKind::Container { id } => {
            check_argument(id).and_then(|()| removal_step(run, &pinned(host, &["rm", id])))
        }
        DockerItemKind::BuildCache => removal_step(run, &pinned(host, &["builder", "prune", "-f"])),
        DockerItemKind::Volume { .. } => Err(RemoveError::Failed(
            "Docker volumes are view-only and cannot be removed here.".to_string(),
        )),
    };
    result.map_err(RemoveError::message)
}

/// Remove dangling images one at a time so a single failure does not hide the rest.
fn remove_untagged_batch(
    host: &str,
    ids: &[String],
    run: &mut impl FnMut(&[String], Duration) -> Result<CommandOutput, CommandError>,
) -> Result<(), String> {
    if ids.is_empty() {
        return Err("No untagged Docker image IDs to remove.".to_string());
    }
    let (mut removed, mut gone) = (0usize, 0usize);
    let mut first_error = None;
    for id in ids {
        match remove_untagged_image(host, id, run) {
            Ok(()) => removed += 1,
            Err(RemoveError::Gone(_)) => gone += 1,
            Err(RemoveError::TimedOut(message)) => {
                first_error = Some(message.to_string());
                break;
            }
            Err(err) => {
                first_error.get_or_insert(err.message());
            }
        }
    }
    match first_error {
        None => Ok(()),
        Some(reason) => {
            let already = if gone > 0 {
                format!(" ({gone} already gone)")
            } else {
                String::new()
            };
            Err(format!(
                "Removed {removed} of {} untagged images{already}. {reason}",
                ids.len()
            ))
        }
    }
}

/// Launch Docker Desktop if installed.
pub fn open_docker_app() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.args(["-a", "Docker"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        platform::prepare_command(&mut cmd);
        cmd.spawn()
            .map(|_| ())
            .map_err(|err| format!("Could not open Docker Desktop: {err}"))
    }

    #[cfg(windows)]
    {
        if let Some(program_files) = env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            let exe = PathBuf::from(program_files)
                .join("Docker")
                .join("Docker")
                .join("Docker Desktop.exe");
            if exe.is_file() {
                let mut cmd = Command::new(exe);
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                platform::prepare_command(&mut cmd);
                return cmd
                    .spawn()
                    .map(|_| ())
                    .map_err(|err| format!("Could not open Docker Desktop: {err}"));
            }
        }

        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", "Docker Desktop"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        platform::prepare_command(&mut cmd);
        cmd.spawn()
            .map(|_| ())
            .map_err(|err| format!("Could not open Docker Desktop: {err}"))
    }
}

/// Return true if a Docker host URI is a Unix socket or a named pipe on this machine.
pub(crate) fn is_local_docker_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if lower.chars().any(char::is_control) {
        return false;
    }
    ["unix:///", "npipe:////./pipe/"].iter().any(|prefix| {
        lower
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty())
    })
}

/// Parse `<name>\t<host>` from `docker context inspect --format '{{.Name}}\t{{.Endpoints.docker.Host}}'`.
pub(crate) fn parse_docker_context(output: &str) -> Option<(String, String)> {
    // Lines are not trimmed first: an empty host leaves a meaningful trailing tab.
    let line = output.lines().find(|l| !l.trim().is_empty())?;
    let (name, host) = line.split_once('\t')?;
    let name = name.trim();
    let host = host.trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_string(), host.to_string()))
}

/// Parse a Docker human-readable size string (such as `"84MB (virtual 1.2GB)"` or `"1.5GiB"`).
/// Returns `None` when the size is missing or unreadable.
pub(crate) fn parse_docker_size(input: &str) -> Option<u64> {
    let before_paren = input.split('(').next().unwrap_or("").trim();
    let num_end = before_paren
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(before_paren.len());
    let (num_str, unit_str) = before_paren.split_at(num_end);
    let value = num_str.parse::<f64>().ok()?;

    let multiplier = match unit_str.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" => 1_000.0,
        "mb" => 1_000_000.0,
        "gb" => 1_000_000_000.0,
        "tb" => 1_000_000_000_000.0,
        "pb" => 1_000_000_000_000_000.0,
        "kib" | "k" => 1024.0,
        "mib" | "m" => 1024.0 * 1024.0,
        "gib" | "g" => 1024.0 * 1024.0 * 1024.0,
        "tib" | "t" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "pib" | "p" => 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };

    // Float-to-integer casts saturate.
    let bytes = (value * multiplier).round();
    bytes.is_finite().then_some(bytes as u64)
}

fn value_size(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_str).and_then(parse_docker_size)
}

/// Parse the JSON emitted by `docker system df -v --format '{{json .}}'`.
pub(crate) fn parse_docker_system_df_v(json: &str) -> Result<Vec<DockerItem>, String> {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return Err("docker system df returned empty output.".to_string());
    }

    let root: Value = serde_json::from_str(trimmed)
        .map_err(|err| format!("Could not parse docker system df output: {err}"))?;
    let Some(obj) = root.as_object() else {
        return Err("Expected a JSON object from docker system df.".to_string());
    };

    let mut images = Vec::new();
    let mut seen_images = HashSet::new();
    let mut untagged_ids: Vec<String> = Vec::new();
    let mut untagged_allocated = Some(0u64);
    let mut untagged_reclaimable = Some(0u64);
    let add = |total: Option<u64>, size: Option<u64>| Some(total?.saturating_add(size?));

    if let Some(raw_images) = obj.get("Images").and_then(Value::as_array) {
        for (idx, entry) in raw_images.iter().enumerate() {
            let id = value_str(entry.get("ID"));
            let repo = value_str(entry.get("Repository"));
            let tag = value_str(entry.get("Tag"));
            let created = value_str(entry.get("CreatedSince"));
            let size = value_size(entry.get("Size"));
            let unique_size = value_size(entry.get("UniqueSize"));
            let containers = value_u64(entry.get("Containers"));
            let has_repo = !repo.is_empty() && repo != "<none>";
            let has_tag = !tag.is_empty() && tag != "<none>";

            if repo == "<none>" && tag == "<none>" && containers == Some(0) && !id.is_empty() {
                if !untagged_ids.contains(&id) {
                    untagged_ids.push(id);
                    untagged_allocated = add(untagged_allocated, size);
                    untagged_reclaimable = add(untagged_reclaimable, unique_size);
                }
                continue;
            }

            let title = if repo.is_empty() && tag.is_empty() {
                id.clone()
            } else {
                format!("{repo}:{tag}")
            };
            let with_created = |text: String| {
                if created.is_empty() {
                    text
                } else {
                    format!("{text} · {created}")
                }
            };
            let (safety, subtitle, explanation) = match containers {
                Some(0) => (
                    DevSafety::Review,
                    with_created("Not used".to_string()),
                    if has_tag && has_repo {
                        "Not used by any container. Removing it deletes it permanently. If you built it locally, you may not be able to get it back."
                    } else {
                        "No tag and not used by any container. If you cannot pull or rebuild it, you may not be able to get it back."
                    },
                ),
                Some(count) => {
                    let noun = if count == 1 {
                        "container"
                    } else {
                        "containers"
                    };
                    (
                        DevSafety::InUse,
                        with_created(format!("Used by {count} {noun}")),
                        "Used by an existing container. Stop and remove the container first if you want to delete this image.",
                    )
                }
                None => (
                    DevSafety::Review,
                    with_created("Use unknown".to_string()),
                    "Docker did not report whether a container uses this image. Check before removing it; if you built it locally, you may not be able to get it back.",
                ),
            };

            let item_id = if id.is_empty() {
                format!("docker:image:index-{idx}")
            } else if has_repo {
                format!("docker:image:{id}:{repo}:{tag}")
            } else {
                format!("docker:image:{id}")
            };
            if !seen_images.insert(item_id.clone()) {
                continue;
            }
            let kind = if has_repo && has_tag {
                DockerItemKind::TaggedImage {
                    id,
                    reference: title.clone(),
                }
            } else {
                DockerItemKind::Image { id }
            };

            images.push(DockerItem {
                id: item_id,
                section: DockerSection::Images,
                kind,
                title: title.clone(),
                subtitle,
                explanation: explanation.to_string(),
                reference: Some(title),
                safety,
                allocated_bytes: size,
                reclaimable_bytes: unique_size,
            });
        }
    }

    if !untagged_ids.is_empty() {
        let count = untagged_ids.len();
        let title = if count == 1 {
            "1 untagged image".to_string()
        } else {
            format!("{count} untagged images")
        };
        images.push(DockerItem {
            id: "docker:untagged-images".to_string(),
            section: DockerSection::Images,
            kind: DockerItemKind::UntaggedImages { ids: untagged_ids },
            title,
            subtitle: "Dangling layers with no tag or container".to_string(),
            explanation:
                "Old untagged images replaced by newer builds. Docker re-downloads or rebuilds them only if needed."
                    .to_string(),
            reference: Some("<none>:<none>".to_string()),
            safety: DevSafety::Safe,
            allocated_bytes: untagged_allocated,
            reclaimable_bytes: untagged_reclaimable,
        });
    }
    sort_by_size_desc(&mut images);

    let mut build_cache = Vec::new();
    if let Some(raw_cache) = obj.get("BuildCache").and_then(Value::as_array) {
        let mut unused_bytes = Some(0u64);
        let mut unused_count = 0usize;
        for entry in raw_cache {
            // Only entries known to be idle; shared ones are also counted under images.
            if value_bool(entry.get("InUse")) != Some(false)
                || value_bool(entry.get("Shared")) == Some(true)
            {
                continue;
            }
            unused_bytes = add(unused_bytes, value_size(entry.get("Size")));
            unused_count += 1;
        }
        if unused_count > 0 && unused_bytes != Some(0) {
            let noun = if unused_count == 1 {
                "entry"
            } else {
                "entries"
            };
            let subtitle = match unused_bytes {
                Some(bytes) => format!(
                    "Frees up to {} · {unused_count} unused cache {noun}",
                    human_bytes(bytes)
                ),
                None => format!("{unused_count} unused cache {noun} · freed space unknown"),
            };
            build_cache.push(DockerItem {
                id: "docker:build-cache".to_string(),
                section: DockerSection::BuildCache,
                kind: DockerItemKind::BuildCache,
                title: "Unused build cache".to_string(),
                subtitle,
                explanation:
                    "Cached layers from past builds. Only dangling cache is removed, so this may free much less than the size shown. Rebuilding will be slower until the layers are created again."
                        .to_string(),
                reference: None,
                safety: DevSafety::Safe,
                allocated_bytes: unused_bytes,
                reclaimable_bytes: None,
            });
        }
    }

    let mut containers = Vec::new();
    if let Some(raw_containers) = obj.get("Containers").and_then(Value::as_array) {
        for (idx, entry) in raw_containers.iter().enumerate() {
            let id = value_str(entry.get("ID"));
            let names = value_str(entry.get("Names"));
            let image = value_str(entry.get("Image"));
            let state = value_str(entry.get("State"));
            let status = value_str(entry.get("Status"));
            let size = value_size(entry.get("Size"));
            let stopped = container_is_stopped(&state, &status);
            let title = if !names.is_empty() {
                names.trim_start_matches('/').to_string()
            } else if !id.is_empty() {
                id.clone()
            } else {
                format!("container-{idx}")
            };
            let subtitle = match (image.is_empty(), status.is_empty()) {
                (false, false) => format!("{image} · {status}"),
                (false, true) => image.clone(),
                (true, false) => status.clone(),
                (true, true) => String::new(),
            };
            let (safety, explanation, reclaimable_bytes) = if stopped {
                (
                    DevSafety::Review,
                    "Files written inside this container are permanently deleted with it."
                        .to_string(),
                    size,
                )
            } else {
                (
                    DevSafety::InUse,
                    "This container is running, paused, restarting or in an unknown state. Stop it before removing it."
                        .to_string(),
                    None,
                )
            };

            let item_id = if id.is_empty() {
                format!("docker:container:index-{idx}")
            } else {
                format!("docker:container:{id}")
            };

            containers.push(DockerItem {
                id: item_id,
                section: DockerSection::Containers,
                kind: DockerItemKind::Container { id },
                title,
                subtitle,
                explanation,
                reference: (!image.is_empty()).then_some(image),
                safety,
                allocated_bytes: size,
                reclaimable_bytes,
            });
        }
    }
    sort_by_size_desc(&mut containers);

    let mut volumes = Vec::new();
    if let Some(raw_volumes) = obj.get("Volumes").and_then(Value::as_array) {
        for entry in raw_volumes {
            let name = value_str(entry.get("Name"));
            let links = value_u64(entry.get("Links"));
            let size = value_size(entry.get("Size"));
            let subtitle = match links {
                None => "Container links unknown".to_string(),
                Some(0) => "Not linked to any container".to_string(),
                Some(1) => "Linked to 1 container".to_string(),
                Some(n) => format!("Linked to {n} containers"),
            };

            volumes.push(DockerItem {
                id: format!("docker:volume:{name}"),
                section: DockerSection::Volumes,
                kind: DockerItemKind::Volume { name: name.clone() },
                title: name.clone(),
                subtitle,
                explanation: "May hold a local database, so volumes are view-only here."
                    .to_string(),
                reference: (!name.is_empty()).then_some(name),
                safety: DevSafety::Keep,
                allocated_bytes: size,
                reclaimable_bytes: None,
            });
        }
    }
    sort_by_size_desc(&mut volumes);

    let mut items =
        Vec::with_capacity(images.len() + build_cache.len() + containers.len() + volumes.len());
    items.extend(images);
    items.extend(build_cache);
    items.extend(containers);
    items.extend(volumes);
    Ok(items)
}

fn sort_by_size_desc(items: &mut [DockerItem]) {
    items.sort_by(|a, b| {
        b.allocated_bytes
            .unwrap_or(0)
            .cmp(&a.allocated_bytes.unwrap_or(0))
            .then_with(|| a.title.cmp(&b.title))
    });
}

fn value_str(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn value_u64(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

fn value_bool(value: Option<&Value>) -> Option<bool> {
    match value {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("true") => Some(true),
        Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

/// True only when Docker positively reports a container that is not running.
fn container_is_stopped(state: &str, status: &str) -> bool {
    let state = state.to_ascii_lowercase();
    let status = status.to_ascii_lowercase();
    let status_busy = ["up", "restarting", "removal"]
        .iter()
        .any(|prefix| status.starts_with(prefix))
        || status.contains("paused");
    if status_busy {
        return false;
    }
    if state.is_empty() {
        ["exited", "created", "dead"]
            .iter()
            .any(|prefix| status.starts_with(prefix))
    } else {
        matches!(state.as_str(), "exited" | "created" | "dead")
    }
}

fn prune_removed_from_snapshot(outcomes: &[DockerRemoveOutcome], disk_image_after: Option<u64>) {
    let removed_ids: HashSet<&str> = outcomes
        .iter()
        .filter(|outcome| outcome.result.is_ok())
        .map(|outcome| outcome.id.as_str())
        .collect();

    if removed_ids.is_empty() && disk_image_after.is_none() {
        return;
    }

    let mut guard = LATEST_DOCKER_SCAN
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if let Some(snapshot) = guard.as_mut()
        && let DockerState::Running {
            items,
            disk_image_bytes,
            ..
        } = &mut snapshot.state
    {
        if !removed_ids.is_empty() {
            items.retain(|item| !removed_ids.contains(item.id.as_str()));
        }
        if let Some(bytes) = disk_image_after {
            *disk_image_bytes = Some(bytes);
        }
    }
}

/// Measure Docker Desktop's disk image using actual on-disk allocated bytes without following symlinks.
fn find_docker_disk_image() -> Option<(u64, String)> {
    for candidate in docker_disk_image_candidates() {
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let bytes = platform::allocated_bytes(&candidate, &meta);
        return Some((bytes, candidate.to_string_lossy().into_owned()));
    }
    None
}

fn docker_disk_image_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let Some(home) = platform::home_dir() else {
            return Vec::new();
        };
        vec![home.join("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw")]
    }

    #[cfg(windows)]
    {
        let Some(local_app_data) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) else {
            return Vec::new();
        };
        let base = PathBuf::from(local_app_data);
        vec![
            base.join("Docker")
                .join("wsl")
                .join("disk")
                .join("docker_data.vhdx"),
            base.join("Docker")
                .join("wsl")
                .join("data")
                .join("ext4.vhdx"),
        ]
    }
}

fn find_docker_binary() -> Option<PathBuf> {
    #[cfg(windows)]
    const BIN_NAME: &str = "docker.exe";
    #[cfg(not(windows))]
    const BIN_NAME: &str = "docker";

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(BIN_NAME);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    for dir in docker_extra_dirs() {
        let candidate = dir.join(BIN_NAME);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

fn docker_extra_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/Applications/Docker.app/Contents/Resources/bin"),
        ]
    }

    #[cfg(windows)]
    {
        let mut dirs = Vec::new();
        if let Some(program_files) = env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            dirs.push(
                PathBuf::from(program_files)
                    .join("Docker")
                    .join("Docker")
                    .join("resources")
                    .join("bin"),
            );
        }
        dirs
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

#[derive(Debug)]
struct CommandOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

#[derive(Debug)]
enum CommandError {
    TimedOut(String),
    Failed(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

/// Build a CLI invocation. Commands pinned with `--host` must not pick up an
/// inherited endpoint or builder; `docker builder prune` is forwarded to buildx,
/// which would otherwise use whichever builder is selected, possibly a remote one.
fn docker_command(program: &Path, args: &[String]) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if args.first().is_some_and(|arg| arg == "--host") {
        cmd.env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            // With `--host`, the "default" builder is that daemon's own BuildKit.
            .env("BUILDX_BUILDER", "default");
    }
    platform::prepare_command(&mut cmd);
    cmd
}

/// A pipe's bytes so far, and a signal sent at end-of-file.
type DrainedPipe = (Arc<Mutex<Vec<u8>>>, Receiver<()>);

/// Read a pipe on its own thread so a chatty child can never block on it.
fn drain(mut pipe: impl Read + Send + 'static) -> DrainedPipe {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let (done, finished) = mpsc::channel();
    let sink = Arc::clone(&buffer);
    thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(read @ 1..) = pipe.read(&mut chunk) {
            sink.lock()
                .unwrap_or_else(|err| err.into_inner())
                .extend_from_slice(&chunk[..read]);
        }
        let _ = done.send(());
    });
    (buffer, finished)
}

fn run_command_with_timeout(
    program: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<CommandOutput, CommandError> {
    let mut child = docker_command(program, args).spawn().map_err(|err| {
        CommandError::Failed(format!("Failed to run docker {}: {err}", args.join(" ")))
    })?;

    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CommandError::TimedOut(format!(
                        "docker {} timed out after {}s.",
                        args.join(" "),
                        timeout.as_secs()
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CommandError::Failed(format!(
                    "Failed waiting for docker: {err}"
                )));
            }
        }
    };

    // A plugin or helper can outlive the CLI and keep the pipes open, so don't
    // wait for end-of-file for ever.
    let grace = Instant::now() + PIPE_GRACE;
    let collect = |pipe: Option<DrainedPipe>| {
        pipe.map(|(buffer, finished)| {
            let _ = finished.recv_timeout(grace.saturating_duration_since(Instant::now()));
            let bytes = buffer.lock().unwrap_or_else(|err| err.into_inner());
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .unwrap_or_default()
    };

    Ok(CommandOutput {
        success: status.success(),
        stdout: collect(stdout),
        stderr: collect(stderr),
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_docker_size_handles_si_iec_and_annotations() {
        assert_eq!(parse_docker_size("0B"), Some(0));
        assert_eq!(parse_docker_size("123B"), Some(123));
        assert_eq!(parse_docker_size("12.5kB"), Some(12_500));
        assert_eq!(parse_docker_size("84MB"), Some(84_000_000));
        assert_eq!(parse_docker_size("1.24GB"), Some(1_240_000_000));
        assert_eq!(parse_docker_size("2.1TB"), Some(2_100_000_000_000));
        assert_eq!(parse_docker_size("512KiB"), Some(512 * 1024));
        assert_eq!(parse_docker_size("2MiB"), Some(2 * 1024 * 1024));
        assert_eq!(parse_docker_size("1.5GiB"), Some(1_610_612_736));
        assert_eq!(parse_docker_size("84MB (virtual 1.2GB)"), Some(84_000_000));
        assert_eq!(parse_docker_size("540MB (100%)"), Some(540_000_000));
        assert_eq!(parse_docker_size("N/A"), None);
        assert_eq!(parse_docker_size(""), None);
        assert_eq!(parse_docker_size("  -  "), None);
        assert_eq!(parse_docker_size("-5MB"), None);
        assert_eq!(parse_docker_size("12XB"), None);
    }

    #[test]
    fn local_docker_host_and_context_parsing() {
        assert!(!is_local_docker_host(""));
        assert!(!is_local_docker_host("   "));
        assert!(!is_local_docker_host("unix://"));
        assert!(!is_local_docker_host("npipe:////server/pipe/docker_engine"));
        assert!(!is_local_docker_host("npipe:////./pipe/"));
        assert!(is_local_docker_host("unix:///var/run/docker.sock"));
        assert!(is_local_docker_host(
            "unix:///Users/alice/.docker/run/docker.sock"
        ));
        assert!(is_local_docker_host("npipe:////./pipe/docker_engine"));
        assert!(is_local_docker_host("NPIPE:////./pipe/docker_engine"));

        assert!(!is_local_docker_host("tcp://10.0.0.5:2375"));
        assert!(!is_local_docker_host("ssh://user@build-server"));
        assert!(!is_local_docker_host("http://remote:2375"));
        assert!(!is_local_docker_host("https://remote:2376"));

        assert_eq!(
            parse_docker_context("desktop-linux\tunix:///Users/alice/.docker/run/docker.sock\n"),
            Some((
                "desktop-linux".to_string(),
                "unix:///Users/alice/.docker/run/docker.sock".to_string()
            ))
        );
        assert_eq!(
            parse_docker_context("prod-ssh\tssh://ops@prod.example\n"),
            Some(("prod-ssh".to_string(), "ssh://ops@prod.example".to_string()))
        );
        assert_eq!(parse_docker_context("no-tab-here\n"), None);
        assert_eq!(parse_docker_context("\n  \n"), None);
    }

    #[test]
    fn parse_docker_system_df_v_categorizes_all_sections() {
        let sample = r#"{
            "Images": [
                {
                    "ID": "sha256:used1",
                    "Repository": "postgres",
                    "Tag": "16",
                    "CreatedSince": "2 weeks ago",
                    "Size": "450MB",
                    "SharedSize": "50MB",
                    "UniqueSize": "400MB",
                    "Containers": "1"
                },
                {
                    "ID": "sha256:unused1",
                    "Repository": "node",
                    "Tag": "20-alpine",
                    "CreatedSince": "3 months ago",
                    "Size": "180MB",
                    "SharedSize": "20MB",
                    "UniqueSize": "160MB",
                    "Containers": 0
                },
                {
                    "ID": "sha256:dangling1",
                    "Repository": "<none>",
                    "Tag": "<none>",
                    "CreatedSince": "4 days ago",
                    "Size": "100MB",
                    "SharedSize": "0B",
                    "UniqueSize": "100MB",
                    "Containers": "0"
                },
                {
                    "ID": "sha256:dangling2",
                    "Repository": "<none>",
                    "Tag": "<none>",
                    "CreatedSince": "5 days ago",
                    "Size": "250MB",
                    "SharedSize": "50MB",
                    "UniqueSize": "200MB",
                    "Containers": 0
                },
                {
                    "ID": "sha256:fallback",
                    "Repository": "alpine",
                    "Tag": "latest",
                    "CreatedSince": "1 day ago",
                    "Size": "8MB",
                    "Containers": "0"
                }
            ],
            "BuildCache": [
                { "ID": "bc1", "InUse": false, "Size": "1.2GB" },
                { "ID": "bc2", "InUse": "false", "Size": "300MB" },
                { "ID": "bc3", "InUse": true, "Size": "900MB" },
                { "ID": "bc4", "InUse": "true", "Size": "100MB" }
            ],
            "Containers": [
                {
                    "ID": "c_run",
                    "Names": "/web-dev",
                    "Image": "node:20-alpine",
                    "State": "running",
                    "Status": "Up 3 hours",
                    "Size": "12MB (virtual 192MB)"
                },
                {
                    "ID": "c_stop",
                    "Names": "old-migrate",
                    "Image": "postgres:16",
                    "State": "exited",
                    "Status": "Exited (0) 2 days ago",
                    "Size": "84MB (virtual 1.2GB)"
                }
            ],
            "Volumes": [
                {
                    "Name": "pgdata",
                    "Links": "1",
                    "Size": "2.4GB"
                },
                {
                    "Name": "orphan_vol",
                    "Links": 0,
                    "Size": "50MB"
                }
            ]
        }"#;

        let items = parse_docker_system_df_v(sample).expect("valid docker df json");

        let used_img = items
            .iter()
            .find(|i| i.title == "postgres:16")
            .expect("used image");
        assert_eq!(used_img.section, DockerSection::Images);
        assert_eq!(used_img.safety, DevSafety::InUse);
        assert_eq!(used_img.allocated_bytes, Some(450_000_000));
        assert_eq!(used_img.reclaimable_bytes, Some(400_000_000));
        assert_eq!(used_img.subtitle, "Used by 1 container · 2 weeks ago");

        let unused_img = items
            .iter()
            .find(|i| i.title == "node:20-alpine")
            .expect("unused image");
        assert_eq!(unused_img.safety, DevSafety::Review);
        assert!(
            unused_img
                .explanation
                .contains("may not be able to get it back")
        );
        assert_eq!(unused_img.reclaimable_bytes, Some(160_000_000));
        assert_eq!(unused_img.subtitle, "Not used · 3 months ago");

        let fallback_img = items
            .iter()
            .find(|i| i.title == "alpine:latest")
            .expect("fallback image");
        assert_eq!(fallback_img.allocated_bytes, Some(8_000_000));
        assert_eq!(fallback_img.reclaimable_bytes, None);

        let untagged = items
            .iter()
            .find(|i| matches!(i.kind, DockerItemKind::UntaggedImages { .. }))
            .expect("untagged group");
        assert_eq!(untagged.title, "2 untagged images");
        assert_eq!(untagged.safety, DevSafety::Safe);
        assert_eq!(untagged.reference.as_deref(), Some("<none>:<none>"));
        assert_eq!(untagged.allocated_bytes, Some(350_000_000));
        assert_eq!(untagged.reclaimable_bytes, Some(300_000_000));
        assert_eq!(
            untagged.kind,
            DockerItemKind::UntaggedImages {
                ids: vec![
                    "sha256:dangling1".to_string(),
                    "sha256:dangling2".to_string()
                ]
            }
        );

        let cache = items
            .iter()
            .find(|i| i.kind == DockerItemKind::BuildCache)
            .expect("build cache");
        assert_eq!(cache.section, DockerSection::BuildCache);
        assert_eq!(cache.title, "Unused build cache");
        assert_eq!(cache.safety, DevSafety::Safe);
        assert_eq!(cache.allocated_bytes, Some(1_500_000_000));
        assert_eq!(cache.reclaimable_bytes, None);
        assert!(cache.subtitle.starts_with("Frees up to 1.4 GB"));

        let running = items
            .iter()
            .find(|i| i.title == "web-dev")
            .expect("running container");
        assert_eq!(running.section, DockerSection::Containers);
        assert_eq!(running.safety, DevSafety::InUse);
        assert_eq!(running.allocated_bytes, Some(12_000_000));

        let stopped = items
            .iter()
            .find(|i| i.title == "old-migrate")
            .expect("stopped container");
        assert_eq!(stopped.safety, DevSafety::Review);
        assert_eq!(stopped.allocated_bytes, Some(84_000_000));
        assert_eq!(
            stopped.explanation,
            "Files written inside this container are permanently deleted with it."
        );

        let pg_vol = items
            .iter()
            .find(|i| i.title == "pgdata")
            .expect("pgdata volume");
        assert_eq!(pg_vol.section, DockerSection::Volumes);
        assert_eq!(pg_vol.safety, DevSafety::Keep);
        assert_eq!(pg_vol.reclaimable_bytes, None);
        assert_eq!(pg_vol.allocated_bytes, Some(2_400_000_000));
        assert_eq!(pg_vol.subtitle, "Linked to 1 container");

        let orphan_vol = items
            .iter()
            .find(|i| i.title == "orphan_vol")
            .expect("orphan volume");
        assert_eq!(orphan_vol.safety, DevSafety::Keep);
        assert_eq!(orphan_vol.reclaimable_bytes, None);
        assert_eq!(orphan_vol.subtitle, "Not linked to any container");
    }

    const HOST: &str = "unix:///tmp/docker.sock";
    const FULL_ID: &str = "sha256:0123456789abcdef0123456789abcdef";
    const SHORT_ID: &str = "0123456789ab";

    fn ok(stdout: &str) -> Result<CommandOutput, CommandError> {
        Ok(CommandOutput {
            success: true,
            stdout: stdout.to_string(),
            stderr: String::new(),
        })
    }

    fn fail(stderr: &str) -> Result<CommandOutput, CommandError> {
        Ok(CommandOutput {
            success: false,
            stdout: String::new(),
            stderr: stderr.to_string(),
        })
    }

    fn timed_out() -> Result<CommandOutput, CommandError> {
        Err(CommandError::TimedOut("timed out".to_string()))
    }

    fn request(kind: DockerItemKind) -> DockerRemoveRequest {
        DockerRemoveRequest {
            id: format!("{kind:?}"),
            kind,
        }
    }

    fn tagged(id: &str, reference: &str) -> DockerItemKind {
        DockerItemKind::TaggedImage {
            id: id.to_string(),
            reference: reference.to_string(),
        }
    }

    /// Run removals against a local `DOCKER_HOST`, recording every command
    /// with the pinning prefix checked and stripped.
    fn remove(
        kinds: Vec<DockerItemKind>,
        mut reply: impl FnMut(&str) -> Result<CommandOutput, CommandError>,
    ) -> (Vec<Result<(), String>>, Vec<String>) {
        let requests: Vec<_> = kinds.into_iter().map(request).collect();
        let mut calls = Vec::new();
        let batch = remove_docker_items_with(
            &requests,
            Some(HOST),
            Some(HOST.into()),
            None,
            None,
            || None,
            |args, _| {
                assert_eq!(args[..2], ["--host".to_string(), HOST.to_string()]);
                let command = args[2..].join(" ");
                calls.push(command.clone());
                reply(&command)
            },
        );
        let results = batch.outcomes.into_iter().map(|o| o.result).collect();
        (results, calls)
    }

    #[test]
    fn unverifiable_endpoints_refuse_inspection_and_every_removal() {
        type Reply = fn() -> Result<CommandOutput, CommandError>;
        let replies: [Reply; 8] = [
            || Err(CommandError::Failed("spawn failed".to_string())),
            timed_out,
            || fail("boom"),
            || ok("garbage"),
            || ok("desktop-linux\t\n"),
            || ok("default\t\n"),
            || ok("odd\t<no value>\n"),
            || ok("odd\t10.0.0.1:2375\n"),
        ];
        for reply in replies {
            let mut calls = 0;
            let state = inspect_docker_state_with(None, None, None, None, &mut None, |args, _| {
                calls += 1;
                assert_eq!(args[0], "context");
                reply()
            });
            assert!(matches!(state, DockerState::Error { ref message, .. }
                if message.contains("Could not confirm")));
            assert_eq!(calls, 1);

            let batch = remove_docker_items_with(
                &[
                    request(DockerItemKind::BuildCache),
                    request(tagged(SHORT_ID, "app:1")),
                ],
                Some(HOST),
                None,
                None,
                None,
                || None,
                |args, _| {
                    assert_eq!(args[0], "context", "nothing else may run");
                    reply()
                },
            );
            assert!(batch.outcomes.iter().all(|o| o.result.is_err()));
        }
    }

    #[test]
    fn removal_is_refused_when_the_local_engine_changed_since_the_scan() {
        for scanned in [None, Some("unix:///tmp/other.sock")] {
            let batch = remove_docker_items_with(
                &[request(DockerItemKind::BuildCache)],
                scanned,
                Some(HOST.into()),
                None,
                None,
                || None,
                |_, _| panic!("nothing may run"),
            );
            assert!(matches!(&batch.outcomes[0].result, Err(m) if m.contains("scan again")));
        }
    }

    #[test]
    fn endpoint_resolution_separates_local_remote_and_unknown() {
        let resolve = |env: Option<&str>, output: &str| {
            resolve_endpoint(
                env.map(OsString::from),
                Some("unix:///var/run/docker.sock"),
                &mut |_, _| ok(output),
            )
        };
        assert_eq!(
            resolve(None, "default\t\n"),
            DockerEndpoint::Local("unix:///var/run/docker.sock".to_string())
        );
        assert_eq!(
            resolve(Some(""), &format!("desktop-linux\t{HOST}\n")),
            DockerEndpoint::Local(HOST.to_string())
        );
        for remote in [
            "ssh://ops@prod",
            "tcp://10.0.0.1:2376",
            "npipe:////server/pipe/x",
        ] {
            assert!(matches!(
                resolve(None, &format!("prod\t{remote}\n")),
                DockerEndpoint::Remote { .. }
            ));
            assert!(matches!(
                resolve(Some(remote), ""),
                DockerEndpoint::Remote { .. }
            ));
        }
        assert!(matches!(
            resolve(Some("somehost:2375"), ""),
            DockerEndpoint::Unknown(_)
        ));
    }

    #[test]
    fn inspection_pins_every_command_to_the_resolved_host() {
        let df = format!(
            r#"{{"Images":[{{"ID":"{SHORT_ID}","Repository":"app","Tag":"1","Size":"10MB","UniqueSize":"10MB","Containers":"0"}}]}}"#
        );
        let mut calls = Vec::new();
        let mut scanned_host = None;
        let state =
            inspect_docker_state_with(None, None, None, None, &mut scanned_host, |args, _| {
                calls.push(args[..3].join(" "));
                match args[0].as_str() {
                    "context" => ok(&format!("desktop-linux\t{HOST}\n")),
                    _ => match args[2].as_str() {
                        "system" => ok(&df),
                        "image" => ok(&format!("{FULL_ID}\tapp:1\n{FULL_ID}\tapp:latest\n")),
                        _ => ok("29.0"),
                    },
                }
            });
        assert_eq!(
            calls[1..],
            ["info", "system", "image"].map(|c| format!("--host {HOST} {c}"))
        );
        let DockerState::Running { items, .. } = state else {
            panic!("expected running");
        };
        assert_eq!(items[0].reclaimable_bytes, Some(0));
        assert!(items[0].explanation.contains("has 2 tags"));
        assert!(items[0].explanation.contains("built it locally"));
    }

    #[test]
    fn pinned_commands_scrub_the_environment() {
        let cmd = docker_command(Path::new("docker"), &pinned(HOST, &["builder", "prune"]));
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(envs.contains(&("DOCKER_HOST".as_ref(), None)));
        assert!(envs.contains(&("DOCKER_CONTEXT".as_ref(), None)));
        assert!(envs.contains(&("BUILDX_BUILDER".as_ref(), Some("default".as_ref()))));

        // Resolving the context must still see the user's environment.
        let cmd = docker_command(Path::new("docker"), &["context".to_string()]);
        assert_eq!(cmd.get_envs().count(), 0);
    }

    #[test]
    fn shared_tags_get_separate_rows_and_free_nothing() {
        let row = |tag: &str| {
            format!(
                r#"{{"ID":"{SHORT_ID}","Repository":"app","Tag":"{tag}","Size":"10MB","UniqueSize":"10MB","Containers":"0"}}"#
            )
        };
        let df = format!(r#"{{"Images":[{},{}]}}"#, row("1"), row("2"));
        let mut items = parse_docker_system_df_v(&df).unwrap();
        account_for_shared_tags(&mut items, Some(""));
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].id, items[1].id);
        assert!(items.iter().all(|i| i.reclaimable_bytes == Some(0)));

        let mut single =
            parse_docker_system_df_v(&format!(r#"{{"Images":[{}]}}"#, row("1"))).unwrap();
        account_for_shared_tags(&mut single, None);
        assert_eq!(single[0].reclaimable_bytes, None);
    }

    #[test]
    fn unknown_values_are_never_treated_as_unused_or_zero() {
        let df = r#"{
            "Images": [
                {"ID":"a","Repository":"<none>","Tag":"<none>","Containers":"N/A","Size":"1MB"},
                {"ID":"b","Repository":"<none>","Tag":"<none>","Containers":-1},
                {"ID":"c","Repository":"<none>","Tag":"<none>"},
                {"ID":"d","Repository":"repo","Tag":"<none>","Containers":"0"},
                {"ID":"e","Repository":"<none>","Tag":"<none>","Containers":"0"}
            ],
            "BuildCache": [
                {"InUse":"false","Shared":"false","Size":"?"},
                {"InUse":"false","Shared":"true","Size":"5MB"},
                {"Size":"7MB"}
            ],
            "Containers": [
                {"ID":"none"},
                {"ID":"paused","State":"paused","Status":"Up 1 hour (Paused)"},
                {"ID":"restarting","State":"restarting"},
                {"ID":"removing","State":"removing"},
                {"ID":"done","State":"exited"}
            ]
        }"#;
        let items = parse_docker_system_df_v(df).unwrap();
        let find = |id: &str| items.iter().find(|i| i.id == id).unwrap();

        for id in ["a", "b", "c", "d"] {
            let suffix = if id == "d" { ":repo:<none>" } else { "" };
            let item = find(&format!("docker:image:{id}{suffix}"));
            assert_eq!(item.safety, DevSafety::Review);
            assert!(matches!(item.kind, DockerItemKind::Image { .. }));
        }
        assert_eq!(find("docker:image:b").allocated_bytes, None);
        let dangling = find("docker:untagged-images");
        assert_eq!(dangling.safety, DevSafety::Safe);
        assert_eq!(dangling.allocated_bytes, None);
        let cache = find("docker:build-cache");
        assert_eq!(cache.allocated_bytes, None);
        assert!(cache.subtitle.starts_with("1 unused cache entry"));

        for id in ["none", "paused", "restarting", "removing"] {
            assert_eq!(
                find(&format!("docker:container:{id}")).safety,
                DevSafety::InUse
            );
        }
        let done = find("docker:container:done");
        assert_eq!(done.safety, DevSafety::Review);
        assert_eq!(done.allocated_bytes, None);
    }

    #[test]
    fn removal_uses_targeted_commands_and_refuses_volumes() {
        let (results, calls) = remove(
            vec![
                tagged(SHORT_ID, "app:1"),
                DockerItemKind::Image {
                    id: "img1".to_string(),
                },
                DockerItemKind::Container {
                    id: "c1".to_string(),
                },
                DockerItemKind::BuildCache,
                DockerItemKind::Volume {
                    name: "pgdata".to_string(),
                },
            ],
            |command| match command {
                "rm c1" => fail("container is running"),
                c if c.contains("{{.Id}}") => ok(&format!("{FULL_ID}\n")),
                c if c.contains("RepoTags") => ok("[]\n"),
                _ => ok(""),
            },
        );
        assert_eq!(
            calls,
            [
                "image inspect --format {{.Id}} app:1",
                "image rm app:1",
                "image inspect --format {{json .RepoTags}} img1",
                "image rm img1",
                "rm c1",
                "builder prune -f",
            ]
        );
        assert!(results[0].is_ok() && results[1].is_ok() && results[3].is_ok());
        assert_eq!(results[2], Err("container is running".to_string()));
        assert!(results[4].as_ref().unwrap_err().contains("view-only"));
    }

    #[test]
    fn moved_or_newly_tagged_images_are_not_removed() {
        for (inspected, tags) in [
            ("sha256:ffffffffffffffff", r#"["app:new"]"#),
            ("", "garbage"),
        ] {
            let (results, calls) = remove(
                vec![
                    tagged(SHORT_ID, "app:1"),
                    DockerItemKind::Image {
                        id: SHORT_ID.to_string(),
                    },
                ],
                |command| {
                    if command.contains("RepoTags") {
                        ok(tags)
                    } else {
                        ok(inspected)
                    }
                },
            );
            assert!(results.iter().all(Result::is_err));
            assert!(calls.iter().all(|c| c.starts_with("image inspect")));
        }
        assert!(same_image_id(SHORT_ID, FULL_ID));
        assert!(same_image_id(FULL_ID, FULL_ID));
        assert!(!same_image_id("0123", FULL_ID));
        assert!(!same_image_id("", ""));
    }

    #[test]
    fn unsafe_arguments_never_reach_docker() {
        let mut kinds = Vec::new();
        for bad in ["", "-f", "--all", "a b", "a\nb", "a\0b"] {
            let id = bad.to_string();
            kinds.push(DockerItemKind::Image { id: id.clone() });
            kinds.push(DockerItemKind::Container { id: id.clone() });
            kinds.push(tagged(SHORT_ID, bad));
            kinds.push(tagged(bad, "app:1"));
            kinds.push(DockerItemKind::UntaggedImages { ids: vec![id] });
        }
        let (results, calls) = remove(kinds, |_| ok(""));
        assert!(results.iter().all(Result::is_err));
        assert!(calls.is_empty());
    }

    #[test]
    fn untagged_batch_reports_what_was_actually_removed() {
        let batch = || DockerItemKind::UntaggedImages {
            ids: ["u1", "u2", "u3"].map(str::to_string).to_vec(),
        };
        let inspect_or = |command: &str, rm: fn(&str) -> Result<CommandOutput, CommandError>| {
            if command.contains("inspect") {
                ok("null")
            } else {
                rm(command)
            }
        };

        let (results, calls) = remove(vec![batch()], |command| {
            inspect_or(command, |c| {
                if c.ends_with("u2") {
                    fail("in use")
                } else {
                    ok("")
                }
            })
        });
        assert_eq!(
            results[0],
            Err("Removed 2 of 3 untagged images. in use".to_string())
        );
        assert!(calls.contains(&"image rm u3".to_string()));

        let (results, _) = remove(vec![batch()], |command| {
            if command.ends_with("u1") && command.contains("inspect") {
                fail("Error: No such image: u1")
            } else {
                inspect_or(command, |_| ok(""))
            }
        });
        assert_eq!(results[0], Ok(()));

        let (results, calls) = remove(vec![batch()], |command| {
            inspect_or(command, |c| {
                if c.ends_with("u2") {
                    timed_out()
                } else {
                    ok("")
                }
            })
        });
        assert_eq!(
            results[0],
            Err(format!(
                "Removed 1 of 3 untagged images. {REMOVE_TIMED_OUT}"
            ))
        );
        assert!(!calls.iter().any(|c| c.ends_with("u3")));
    }

    #[test]
    fn timeouts_are_not_reported_as_failures_to_remove() {
        let (results, _) = remove(vec![DockerItemKind::BuildCache], |_| timed_out());
        assert_eq!(results[0], Err(REMOVE_TIMED_OUT.to_string()));

        let (results, calls) = remove(vec![tagged(SHORT_ID, "app:1")], |_| timed_out());
        assert_eq!(results[0], Err(CHECK_TIMED_OUT.to_string()));
        assert_eq!(calls.len(), 1);
    }

    #[cfg(unix)]
    fn shell(script: &str, timeout: Duration) -> Result<CommandOutput, CommandError> {
        let args = ["-c".to_string(), script.to_string()];
        run_command_with_timeout(Path::new("/bin/sh"), &args, timeout)
    }

    #[cfg(unix)]
    #[test]
    fn command_runner_survives_large_output_held_pipes_and_timeouts() {
        let out = shell(
            "head -c 1000000 /dev/zero; head -c 1000000 /dev/zero >&2",
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!((out.stdout.len(), out.stderr.len()), (1_000_000, 1_000_000));

        let start = Instant::now();
        let out = shell("sleep 30 & echo hi", Duration::from_secs(20)).unwrap();
        assert_eq!(out.stdout, "hi\n");
        assert!(start.elapsed() < Duration::from_secs(15));

        let start = Instant::now();
        let result = shell("sleep 30; echo late", Duration::from_millis(100));
        assert!(matches!(result, Err(CommandError::TimedOut(_))));
        assert!(start.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn format_docker_prompt_summary_covers_states() {
        let stopped = DockerSnapshot {
            state: DockerState::Stopped {
                disk_image_bytes: Some(4 * 1024 * 1024 * 1024),
                disk_image_path: None,
            },
            scanned_at: 0,
        };
        let stopped_text = format_docker_prompt_summary(&stopped);
        assert!(stopped_text.contains("stopped"));
        assert!(stopped_text.contains("4.0 GB"));
        assert!(stopped_text.contains("Do NOT run any docker commands"));

        let remote = DockerSnapshot {
            state: DockerState::RemoteContext {
                context: "prod".to_string(),
                host: "ssh://ops@prod".to_string(),
                disk_image_bytes: None,
                disk_image_path: None,
            },
            scanned_at: 0,
        };
        let remote_text = format_docker_prompt_summary(&remote);
        assert!(remote_text.contains("remote context 'prod'"));
        assert!(remote_text.contains("ssh://ops@prod"));
        assert!(remote_text.contains("Do NOT run any docker commands"));

        let items: Vec<DockerItem> = (0..18)
            .map(|i| DockerItem {
                id: format!("docker:image:i{i}"),
                section: DockerSection::Images,
                kind: DockerItemKind::Image {
                    id: format!("i{i}"),
                },
                title: format!("repo/app:{i}"),
                subtitle: "Not used".to_string(),
                explanation: String::new(),
                reference: Some(format!("repo/app:{i}")),
                safety: DevSafety::Safe,
                allocated_bytes: Some((i as u64 + 1) * 100 * 1024 * 1024),
                reclaimable_bytes: Some((i as u64 + 1) * 100 * 1024 * 1024),
            })
            .collect();
        let running = DockerSnapshot {
            state: DockerState::Running {
                disk_image_bytes: Some(20 * 1024 * 1024 * 1024),
                disk_image_path: None,
                items,
            },
            scanned_at: 0,
        };
        let running_text = format_docker_prompt_summary(&running);
        assert!(running_text.contains("running"));
        assert!(running_text.contains("18 items inspected"));
        assert!(running_text.contains("repo/app:17"));
        assert!(!running_text.contains("repo/app:0 ("));
        assert!(running_text.contains("and 3 more Docker items"));
        assert!(running_text.contains("Do NOT run any docker commands"));
    }
}
