//! Docker daemon detection, read-only usage inspection, and guarded item removal.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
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
const MAX_PROMPT_ITEMS: usize = 15;

static LATEST_DOCKER_SCAN: Mutex<Option<DockerSnapshot>> = Mutex::new(None);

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
    Image { id: String },
    UntaggedImages { ids: Vec<String> },
    BuildCache,
    Container { id: String },
    Volume { name: String },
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

    let state = inspect_docker_state(disk_image_bytes, disk_image_path);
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
) -> DockerState {
    let Some(docker_bin) = find_docker_binary() else {
        return DockerState::NotInstalled {
            disk_image_bytes,
            disk_image_path,
        };
    };

    if let Some((context, host)) = check_remote_context(&docker_bin) {
        return DockerState::RemoteContext {
            context,
            host,
            disk_image_bytes,
            disk_image_path,
        };
    }

    let info = run_command_with_timeout(
        &docker_bin,
        &["info", "--format", "{{.ServerVersion}}"],
        INFO_TIMEOUT,
    );
    if !matches!(info, Ok(ref out) if out.success) {
        return DockerState::Stopped {
            disk_image_bytes,
            disk_image_path,
        };
    }

    let df = match run_command_with_timeout(
        &docker_bin,
        &["system", "df", "-v", "--format", "{{json .}}"],
        DF_TIMEOUT,
    ) {
        Ok(out) if out.success => out.stdout,
        Ok(out) => {
            let detail = out.stderr.trim();
            let message = if detail.is_empty() {
                "docker system df failed.".to_string()
            } else {
                detail.to_string()
            };
            return DockerState::Error {
                message,
                disk_image_bytes,
                disk_image_path,
            };
        }
        Err(err) => {
            return DockerState::Error {
                message: err,
                disk_image_bytes,
                disk_image_path,
            };
        }
    };

    match parse_docker_system_df_v(&df) {
        Ok(items) => DockerState::Running {
            disk_image_bytes,
            disk_image_path,
            items,
        },
        Err(message) => DockerState::Error {
            message,
            disk_image_bytes,
            disk_image_path,
        },
    }
}

/// Remove the requested Docker items using targeted, non-forced CLI commands.
pub fn remove_docker_items(requests: &[DockerRemoveRequest]) -> DockerRemoveBatchResult {
    let disk_image_before = find_docker_disk_image().map(|(bytes, _)| bytes);

    let Some(docker_bin) = find_docker_binary() else {
        let outcomes = requests
            .iter()
            .map(|req| DockerRemoveOutcome {
                id: req.id.clone(),
                result: Err("Docker CLI is not installed.".to_string()),
            })
            .collect();
        return DockerRemoveBatchResult {
            outcomes,
            disk_image_before,
            disk_image_after: disk_image_before,
        };
    };

    if let Some((context, host)) = check_remote_context(&docker_bin) {
        let message =
            format!("Refusing to remove Docker items on remote context '{context}' ({host}).");
        let outcomes = requests
            .iter()
            .map(|req| DockerRemoveOutcome {
                id: req.id.clone(),
                result: Err(message.clone()),
            })
            .collect();
        return DockerRemoveBatchResult {
            outcomes,
            disk_image_before,
            disk_image_after: disk_image_before,
        };
    }

    let batch = remove_docker_items_with(
        requests,
        disk_image_before,
        || find_docker_disk_image().map(|(bytes, _)| bytes),
        |args| {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = run_command_with_timeout(&docker_bin, &arg_refs, REMOVE_TIMEOUT)?;
            if out.success {
                Ok(())
            } else {
                let stderr = out.stderr.trim();
                let stdout = out.stdout.trim();
                let message = if !stderr.is_empty() {
                    stderr.to_string()
                } else if !stdout.is_empty() {
                    stdout.to_string()
                } else {
                    format!("docker {} failed.", arg_refs.join(" "))
                };
                Err(message)
            }
        },
    );

    prune_removed_from_snapshot(&batch.outcomes, batch.disk_image_after);
    batch
}

pub(crate) fn remove_docker_items_with(
    requests: &[DockerRemoveRequest],
    disk_image_before: Option<u64>,
    measure_after: impl FnOnce() -> Option<u64>,
    mut run_docker: impl FnMut(&[String]) -> Result<(), String>,
) -> DockerRemoveBatchResult {
    let mut outcomes = Vec::with_capacity(requests.len());

    for req in requests {
        let result = match &req.kind {
            DockerItemKind::Image { id } => {
                if id.trim().is_empty() {
                    Err("Missing Docker image ID.".to_string())
                } else {
                    run_docker(&["image".to_string(), "rm".to_string(), id.clone()])
                }
            }
            DockerItemKind::UntaggedImages { ids } => {
                let clean_ids: Vec<String> = ids
                    .iter()
                    .map(|id| id.trim())
                    .filter(|id| !id.is_empty())
                    .map(ToString::to_string)
                    .collect();
                if clean_ids.is_empty() {
                    Err("No untagged Docker image IDs to remove.".to_string())
                } else {
                    let mut args = Vec::with_capacity(2 + clean_ids.len());
                    args.push("image".to_string());
                    args.push("rm".to_string());
                    args.extend(clean_ids);
                    run_docker(&args)
                }
            }
            DockerItemKind::Container { id } => {
                if id.trim().is_empty() {
                    Err("Missing Docker container ID.".to_string())
                } else {
                    run_docker(&["rm".to_string(), id.clone()])
                }
            }
            DockerItemKind::BuildCache => {
                run_docker(&["builder".to_string(), "prune".to_string(), "-f".to_string()])
            }
            DockerItemKind::Volume { .. } => {
                Err("Docker volumes are view-only and cannot be removed here.".to_string())
            }
        };

        outcomes.push(DockerRemoveOutcome {
            id: req.id.clone(),
            result,
        });
    }

    let disk_image_after = measure_after();
    DockerRemoveBatchResult {
        outcomes,
        disk_image_before,
        disk_image_after,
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

/// Return true if a Docker host URI refers to the local machine.
pub(crate) fn is_local_docker_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("unix://") || lower.starts_with("npipe://")
}

/// Parse `<name>\t<host>` from `docker context inspect --format '{{.Name}}\t{{.Endpoints.docker.Host}}'`.
pub(crate) fn parse_docker_context(output: &str) -> Option<(String, String)> {
    let line = output.lines().map(str::trim).find(|l| !l.is_empty())?;
    let (name, host) = line.split_once('\t')?;
    let name = name.trim();
    let host = host.trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_string(), host.to_string()))
}

fn check_remote_context(docker_bin: &Path) -> Option<(String, String)> {
    if let Ok(host) = env::var("DOCKER_HOST") {
        let trimmed = host.trim();
        if !trimmed.is_empty() && !is_local_docker_host(trimmed) {
            return Some(("DOCKER_HOST".to_string(), trimmed.to_string()));
        }
    }

    let out = run_command_with_timeout(
        docker_bin,
        &[
            "context",
            "inspect",
            "--format",
            "{{.Name}}\t{{.Endpoints.docker.Host}}",
        ],
        CONTEXT_TIMEOUT,
    )
    .ok()?;

    if !out.success {
        return None;
    }

    let (name, host) = parse_docker_context(&out.stdout)?;
    if !host.is_empty() && !is_local_docker_host(&host) {
        Some((name, host))
    } else {
        None
    }
}

/// Parse a Docker human-readable size string (such as `"84MB (virtual 1.2GB)"` or `"1.5GiB"`).
pub(crate) fn parse_docker_size(input: &str) -> u64 {
    let before_paren = input.split('(').next().unwrap_or("").trim();
    if before_paren.is_empty() || before_paren.eq_ignore_ascii_case("N/A") || before_paren == "-" {
        return 0;
    }

    let num_end = before_paren
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(before_paren.len());
    let (num_str, unit_str) = before_paren.split_at(num_end);
    let Ok(value) = num_str.trim().parse::<f64>() else {
        return 0;
    };
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }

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
        _ => return 0,
    };

    let bytes = (value * multiplier).round();
    if !bytes.is_finite() || bytes <= 0.0 {
        0
    } else if bytes >= u64::MAX as f64 {
        u64::MAX
    } else {
        bytes as u64
    }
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
    let mut untagged_ids = Vec::new();
    let mut untagged_allocated = 0u64;
    let mut untagged_reclaimable = 0u64;

    if let Some(raw_images) = obj.get("Images").and_then(Value::as_array) {
        for (idx, entry) in raw_images.iter().enumerate() {
            let id = value_str(entry.get("ID"));
            let repo = value_str(entry.get("Repository"));
            let tag = value_str(entry.get("Tag"));
            let created = value_str(entry.get("CreatedSince"));
            let size = entry
                .get("Size")
                .and_then(Value::as_str)
                .map(parse_docker_size)
                .unwrap_or(0);
            let unique_size = match entry.get("UniqueSize").and_then(Value::as_str) {
                Some(raw) => {
                    let t = raw.trim();
                    if t.is_empty() || t.eq_ignore_ascii_case("N/A") {
                        size
                    } else {
                        parse_docker_size(t)
                    }
                }
                None => size,
            };
            let containers = value_u64(entry.get("Containers"));

            if repo == "<none>" && tag == "<none>" && containers == 0 {
                if !id.is_empty() {
                    untagged_ids.push(id);
                }
                untagged_allocated = untagged_allocated.saturating_add(size);
                untagged_reclaimable = untagged_reclaimable.saturating_add(unique_size);
                continue;
            }

            let title = if repo.is_empty() && tag.is_empty() {
                id.clone()
            } else {
                format!("{repo}:{tag}")
            };
            let (safety, subtitle, explanation) = if containers > 0 {
                let noun = if containers == 1 {
                    "container"
                } else {
                    "containers"
                };
                let sub = if created.is_empty() {
                    format!("Used by {containers} {noun}")
                } else {
                    format!("Used by {containers} {noun} · {created}")
                };
                (
                    DevSafety::InUse,
                    sub,
                    "Used by an existing container. Stop and remove the container first if you want to delete this image.".to_string(),
                )
            } else {
                let sub = if created.is_empty() {
                    "Not used".to_string()
                } else {
                    format!("Not used · {created}")
                };
                (
                    DevSafety::Safe,
                    sub,
                    "Unused image. Removing it frees its unique layers; Docker can pull or rebuild it later.".to_string(),
                )
            };

            let item_id = if id.is_empty() {
                format!("docker:image:index-{idx}")
            } else {
                format!("docker:image:{id}")
            };

            images.push(DockerItem {
                id: item_id,
                section: DockerSection::Images,
                kind: DockerItemKind::Image { id },
                title: title.clone(),
                subtitle,
                explanation,
                reference: Some(title),
                safety,
                allocated_bytes: Some(size),
                reclaimable_bytes: Some(unique_size),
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
            allocated_bytes: Some(untagged_allocated),
            reclaimable_bytes: Some(untagged_reclaimable),
        });
    }
    sort_by_size_desc(&mut images);

    let mut build_cache = Vec::new();
    if let Some(raw_cache) = obj.get("BuildCache").and_then(Value::as_array) {
        let mut unused_bytes = 0u64;
        let mut unused_count = 0usize;
        for entry in raw_cache {
            if value_bool(entry.get("InUse")) {
                continue;
            }
            let size = entry
                .get("Size")
                .and_then(Value::as_str)
                .map(parse_docker_size)
                .unwrap_or(0);
            unused_bytes = unused_bytes.saturating_add(size);
            unused_count += 1;
        }
        if unused_bytes > 0 {
            let noun = if unused_count == 1 {
                "entry"
            } else {
                "entries"
            };
            build_cache.push(DockerItem {
                id: "docker:build-cache".to_string(),
                section: DockerSection::BuildCache,
                kind: DockerItemKind::BuildCache,
                title: "Unused build cache".to_string(),
                subtitle: format!("{unused_count} unused cache {noun}"),
                explanation:
                    "Cached layers from past builds. Rebuilding will be slower until they are created again."
                        .to_string(),
                reference: None,
                safety: DevSafety::Safe,
                allocated_bytes: Some(unused_bytes),
                reclaimable_bytes: Some(unused_bytes),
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
            let size = entry
                .get("Size")
                .and_then(Value::as_str)
                .map(parse_docker_size)
                .unwrap_or(0);

            let is_running = state.eq_ignore_ascii_case("running") || status.starts_with("Up");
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
            let (safety, explanation, reclaimable_bytes) = if is_running {
                (
                    DevSafety::InUse,
                    "Currently running container. Stop it before removing it.".to_string(),
                    None,
                )
            } else {
                (
                    DevSafety::Review,
                    "Files written inside this container are permanently deleted with it."
                        .to_string(),
                    Some(size),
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
                allocated_bytes: Some(size),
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
            let size = entry
                .get("Size")
                .and_then(Value::as_str)
                .map(parse_docker_size)
                .unwrap_or(0);
            let subtitle = match links {
                0 => "Not linked to any container".to_string(),
                1 => "Linked to 1 container".to_string(),
                n => format!("Linked to {n} containers"),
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
                allocated_bytes: Some(size),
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

fn value_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn value_bool(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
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

struct CommandOutput {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<CommandOutput, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::prepare_command(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("Failed to run docker {}: {err}", args.join(" ")))?;

    let stdout_handle = child.stdout.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(format!(
                        "docker {} timed out after {}s.",
                        args.join(" "),
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("Failed waiting for docker: {err}"));
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();

    let status = status?;
    Ok(CommandOutput {
        success: status.success(),
        stdout,
        stderr,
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
        assert_eq!(parse_docker_size("0B"), 0);
        assert_eq!(parse_docker_size("123B"), 123);
        assert_eq!(parse_docker_size("12.5kB"), 12_500);
        assert_eq!(parse_docker_size("84MB"), 84_000_000);
        assert_eq!(parse_docker_size("1.24GB"), 1_240_000_000);
        assert_eq!(parse_docker_size("2.1TB"), 2_100_000_000_000);
        assert_eq!(parse_docker_size("512KiB"), 512 * 1024);
        assert_eq!(parse_docker_size("2MiB"), 2 * 1024 * 1024);
        assert_eq!(parse_docker_size("1.5GiB"), 1_610_612_736);
        assert_eq!(parse_docker_size("84MB (virtual 1.2GB)"), 84_000_000);
        assert_eq!(parse_docker_size("540MB (100%)"), 540_000_000);
        assert_eq!(parse_docker_size("N/A"), 0);
        assert_eq!(parse_docker_size(""), 0);
        assert_eq!(parse_docker_size("  -  "), 0);
    }

    #[test]
    fn local_docker_host_and_context_parsing() {
        assert!(is_local_docker_host(""));
        assert!(is_local_docker_host("   "));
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
        assert_eq!(unused_img.safety, DevSafety::Safe);
        assert_eq!(unused_img.reclaimable_bytes, Some(160_000_000));
        assert_eq!(unused_img.subtitle, "Not used · 3 months ago");

        let fallback_img = items
            .iter()
            .find(|i| i.title == "alpine:latest")
            .expect("fallback image");
        assert_eq!(fallback_img.allocated_bytes, Some(8_000_000));
        assert_eq!(fallback_img.reclaimable_bytes, Some(8_000_000));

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
        assert_eq!(cache.reclaimable_bytes, Some(1_500_000_000));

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

    #[test]
    fn remove_docker_items_uses_safe_args_refuses_volumes_and_reports_delta() {
        let requests = vec![
            DockerRemoveRequest {
                id: "docker:image:img1".to_string(),
                kind: DockerItemKind::Image {
                    id: "img1".to_string(),
                },
            },
            DockerRemoveRequest {
                id: "docker:untagged-images".to_string(),
                kind: DockerItemKind::UntaggedImages {
                    ids: vec!["u1".to_string(), "u2".to_string()],
                },
            },
            DockerRemoveRequest {
                id: "docker:container:c1".to_string(),
                kind: DockerItemKind::Container {
                    id: "c1".to_string(),
                },
            },
            DockerRemoveRequest {
                id: "docker:build-cache".to_string(),
                kind: DockerItemKind::BuildCache,
            },
            DockerRemoveRequest {
                id: "docker:volume:pgdata".to_string(),
                kind: DockerItemKind::Volume {
                    name: "pgdata".to_string(),
                },
            },
        ];

        let mut recorded_calls: Vec<Vec<String>> = Vec::new();
        let batch = remove_docker_items_with(
            &requests,
            Some(10_000_000_000),
            || Some(7_500_000_000),
            |args| {
                recorded_calls.push(args.to_vec());
                if args == ["rm", "c1"] {
                    Err("container is running".to_string())
                } else {
                    Ok(())
                }
            },
        );

        assert_eq!(
            recorded_calls,
            vec![
                vec!["image", "rm", "img1"],
                vec!["image", "rm", "u1", "u2"],
                vec!["rm", "c1"],
                vec!["builder", "prune", "-f"],
            ]
        );
        for call in &recorded_calls {
            assert!(
                !call
                    .iter()
                    .any(|a| a == "--force" || a == "-f" && call[0] != "builder")
            );
            assert!(!call.iter().any(|a| a == "--all" || a == "system"));
        }

        assert_eq!(batch.disk_image_before, Some(10_000_000_000));
        assert_eq!(batch.disk_image_after, Some(7_500_000_000));
        assert_eq!(batch.outcomes.len(), 5);
        assert!(batch.outcomes[0].result.is_ok());
        assert!(batch.outcomes[1].result.is_ok());
        assert_eq!(
            batch.outcomes[2].result,
            Err("container is running".to_string())
        );
        assert!(batch.outcomes[3].result.is_ok());
        assert!(batch.outcomes[4].result.is_err());
        assert!(
            batch.outcomes[4]
                .result
                .as_ref()
                .unwrap_err()
                .contains("view-only")
        );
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
