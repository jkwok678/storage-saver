//! Project artifact and linked Git worktree discovery.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::platform;
use crate::scan;

use super::types::{
    DevEnv, DevGroup, DevItem, DevItemKind, DevSafety, DevScanConfig, ReclaimableSize,
};

const MAX_DEPTH: usize = 8;
const GITDIR_READ_LIMIT: u64 = 512;

/// Top-level folders directly inside `home` that are skipped during project discovery.
const HOME_SKIP_DIRS: &[&str] = &[
    "library",
    ".trash",
    "applications",
    "movies",
    "music",
    "pictures",
    "public",
    "onedrive",
    "dropbox",
    "google drive",
    "icloud drive",
    "box",
    "appdata",
    "cloudstorage",
];

struct WalkRoot {
    path: PathBuf,
    is_home: bool,
}

struct ArtifactSpec {
    rel_parts: &'static [&'static str],
    label: &'static str,
    subtitle: &'static str,
    explanation: &'static str,
    proof: fn(&Path, &Path) -> bool,
}

const ARTIFACT_SPECS: &[ArtifactSpec] = &[
    ArtifactSpec {
        rel_parts: &["target"],
        label: "target",
        subtitle: "Rust build output",
        explanation: "Cargo builds this again automatically. The next build will be slower.",
        proof: has_rust_target_proof,
    },
    ArtifactSpec {
        rel_parts: &["node_modules"],
        label: "node_modules",
        subtitle: "JavaScript dependencies",
        explanation: "Installed from your lockfile. If you use pnpm, most of this space may be shared with the pnpm store, so removing it alone may free very little.",
        proof: has_node_modules_proof,
    },
    ArtifactSpec {
        rel_parts: &[".venv"],
        label: ".venv",
        subtitle: "Python virtual environment",
        explanation: "Can be recreated from your project's dependencies.",
        proof: has_python_venv_proof,
    },
    ArtifactSpec {
        rel_parts: &["venv"],
        label: "venv",
        subtitle: "Python virtual environment",
        explanation: "Can be recreated from your project's dependencies.",
        proof: has_python_venv_proof,
    },
    ArtifactSpec {
        rel_parts: &[".next"],
        label: ".next",
        subtitle: "Next.js build output",
        explanation: "Next.js rebuilds this automatically on the next dev or build run.",
        proof: has_next_proof,
    },
    ArtifactSpec {
        rel_parts: &[".turbo"],
        label: ".turbo",
        subtitle: "Turborepo cache",
        explanation: "Turborepo regenerates this cache as needed.",
        proof: has_turbo_proof,
    },
    ArtifactSpec {
        rel_parts: &[".mastra", "output"],
        label: ".mastra/output",
        subtitle: "Mastra build output",
        explanation: "Mastra regenerates this output on the next build.",
        proof: has_mastra_output_proof,
    },
];

pub(super) fn detect_projects(env: &DevEnv, config: &DevScanConfig) -> Vec<DevItem> {
    let mut roots = Vec::new();
    let t3_scratch_root = env.home.as_ref().map(|h| h.join(".t3").join("scratch"));
    let t3_worktrees_root = env.home.as_ref().map(|h| h.join(".t3").join("worktrees"));

    if let Some(home) = &env.home {
        roots.push(WalkRoot {
            path: home.clone(),
            is_home: true,
        });
    }

    for extra in &config.extra_project_roots {
        roots.push(WalkRoot {
            path: extra.clone(),
            is_home: false,
        });
    }

    if let Some(scratch) = &t3_scratch_root {
        roots.push(WalkRoot {
            path: scratch.clone(),
            is_home: false,
        });
    }

    if let Some(worktrees) = &t3_worktrees_root {
        roots.push(WalkRoot {
            path: worktrees.clone(),
            is_home: false,
        });
    }

    let mut visited = HashSet::new();
    let mut emitted_items = HashSet::new();
    let mut items = Vec::new();

    let canonical_scratch = t3_scratch_root
        .as_deref()
        .filter(|p| is_real_dir(p))
        .map(canonical_key);

    for root in &roots {
        if !is_real_dir(&root.path) || platform::is_excluded(&root.path) {
            continue;
        }
        walk_dir(
            &root.path,
            0,
            root.is_home,
            canonical_scratch.as_deref(),
            &mut visited,
            &mut emitted_items,
            &mut items,
        );
    }

    items
}

fn walk_dir(
    dir: &Path,
    depth: usize,
    is_home: bool,
    canonical_scratch: Option<&Path>,
    visited: &mut HashSet<PathBuf>,
    emitted_items: &mut HashSet<PathBuf>,
    items: &mut Vec<DevItem>,
) {
    let dir_key = canonical_key(dir);
    if !visited.insert(dir_key.clone()) {
        return;
    }

    if let Some(worktree_item) = detect_linked_worktree(dir, &dir_key, canonical_scratch) {
        if emitted_items.insert(dir_key) {
            items.push(worktree_item);
        }
        // Do not inspect artifacts or recurse inside linked Git worktrees.
        return;
    }

    let project_name = format_project_name(dir, &dir_key, canonical_scratch);
    let mut skip_children = Vec::new();

    for spec in ARTIFACT_SPECS {
        let Some(artifact_path) = resolve_real_dir_parts(dir, spec.rel_parts) else {
            continue;
        };
        if !(spec.proof)(dir, &artifact_path) {
            continue;
        }
        let artifact_key = canonical_key(&artifact_path);
        if spec.rel_parts.len() == 1 {
            skip_children.push(artifact_key.clone());
        }
        if !emitted_items.insert(artifact_key) {
            continue;
        }

        let path_str = artifact_path.to_string_lossy().into_owned();
        items.push(DevItem {
            id: path_str.clone(),
            group: DevGroup::Projects,
            kind: DevItemKind::ProjectArtifact,
            title: format!("{project_name} / {}", spec.label),
            subtitle: spec.subtitle.into(),
            explanation: spec.explanation.into(),
            path: Some(path_str),
            safety: DevSafety::Safe,
            command: None,
            allocated_bytes: scan::stored_size(&artifact_path),
            reclaimable: ReclaimableSize::Measuring,
            modified: modified_secs(&artifact_path),
        });
    }

    if depth >= MAX_DEPTH {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() || !file_type.is_dir() {
            continue;
        }

        let name = entry.file_name();
        let name_str = name.to_string_lossy();

        // Do not recursively walk arbitrary hidden directories.
        if name_str.starts_with('.') {
            continue;
        }

        if is_home && depth == 0 && is_home_skip_dir(&name_str) {
            continue;
        }

        let child = entry.path();
        if platform::is_excluded(&child) {
            continue;
        }

        let child_key = canonical_key(&child);
        if skip_children.contains(&child_key) {
            continue;
        }

        walk_dir(
            &child,
            depth + 1,
            is_home,
            canonical_scratch,
            visited,
            emitted_items,
            items,
        );
    }
}

fn detect_linked_worktree(
    dir: &Path,
    dir_key: &Path,
    canonical_scratch: Option<&Path>,
) -> Option<DevItem> {
    let dot_git = dir.join(".git");
    let meta = fs::symlink_metadata(&dot_git).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }

    let mut file = File::open(&dot_git).ok()?;
    let mut buf = Vec::new();
    file.by_ref()
        .take(GITDIR_READ_LIMIT)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    let trimmed = text.trim();
    if !trimmed.starts_with("gitdir:") {
        return None;
    }
    if !trimmed.contains("/worktrees/") && !trimmed.contains("\\worktrees\\") {
        return None;
    }

    let project_name = format_project_name(dir, dir_key, canonical_scratch);
    let dir_str = dir.to_string_lossy().into_owned();
    Some(DevItem {
        id: dir_str.clone(),
        group: DevGroup::Projects,
        kind: DevItemKind::GitWorktree,
        title: format!("{project_name} (worktree)"),
        subtitle: "Git worktree".into(),
        explanation: "A linked Git worktree. Remove it with Git so the main repository's worktree list stays clean.".into(),
        path: Some(dir_str),
        safety: DevSafety::Command,
        command: Some(format!("git worktree remove {:?}", dir.to_string_lossy())),
        allocated_bytes: scan::stored_size(dir),
        reclaimable: ReclaimableSize::NotApplicable,
        modified: modified_secs(dir),
    })
}

fn format_project_name(dir: &Path, dir_key: &Path, canonical_scratch: Option<&Path>) -> String {
    if let Some(scratch_root) = canonical_scratch
        && let Ok(rel) = dir_key.strip_prefix(scratch_root)
        && !rel.as_os_str().is_empty()
    {
        let rel_display = rel.to_string_lossy().replace('\\', "/");
        return format!("T3 scratch: {rel_display}");
    }

    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned())
}

fn has_rust_target_proof(project_dir: &Path, target_dir: &Path) -> bool {
    is_real_file(&project_dir.join("Cargo.toml"))
        && (is_real_file(&target_dir.join(".rustc_info.json"))
            || is_real_file(&target_dir.join("CACHEDIR.TAG"))
            || is_real_dir(&target_dir.join("debug"))
            || is_real_dir(&target_dir.join("release")))
}

fn has_node_modules_proof(project_dir: &Path, _artifact_dir: &Path) -> bool {
    is_real_file(&project_dir.join("package.json"))
}

fn has_python_venv_proof(_project_dir: &Path, venv_dir: &Path) -> bool {
    is_real_file(&venv_dir.join("pyvenv.cfg"))
}

fn has_next_proof(project_dir: &Path, _artifact_dir: &Path) -> bool {
    is_real_file(&project_dir.join("package.json"))
        || is_real_file(&project_dir.join("next.config.js"))
        || is_real_file(&project_dir.join("next.config.mjs"))
        || is_real_file(&project_dir.join("next.config.ts"))
        || is_real_file(&project_dir.join("next.config.cjs"))
}

fn has_turbo_proof(project_dir: &Path, _artifact_dir: &Path) -> bool {
    is_real_file(&project_dir.join("package.json")) || is_real_file(&project_dir.join("turbo.json"))
}

fn has_mastra_output_proof(project_dir: &Path, _artifact_dir: &Path) -> bool {
    is_real_file(&project_dir.join("package.json"))
}

/// Walk path segments step-by-step ensuring no segment is a symlink and the final path is a directory.
fn resolve_real_dir_parts(base: &Path, parts: &[&str]) -> Option<PathBuf> {
    let mut current = base.to_path_buf();
    for part in parts {
        current.push(part);
        if !is_real_dir(&current) {
            return None;
        }
    }
    Some(current)
}

fn is_home_skip_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    HOME_SKIP_DIRS.contains(&lower.as_str())
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn canonical_key(path: &Path) -> PathBuf {
    let resolved = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        platform::lowercase(&resolved)
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

fn modified_secs(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "storage-saver-projects-test-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_env(home: PathBuf) -> DevEnv {
        DevEnv {
            home: Some(home),
            temp_dir: None,
            shared_tmp: None,
            claude_config_dir: None,
            claude_tmp_dir: None,
            codex_home: None,
            pi_dir: None,
            xdg_cache_home: None,
            xdg_data_home: None,
            local_app_data: None,
            uid: None,
            now_secs: 1_700_000_000,
        }
    }

    #[test]
    fn detects_proven_artifacts_and_ignores_unproven_dirs() {
        let root = make_temp_dir("artifacts");
        let rust_proj = root.join("rust-app");
        fs::create_dir_all(rust_proj.join("target").join("debug")).unwrap();
        fs::write(rust_proj.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();

        let fake_target = root.join("docs");
        fs::create_dir_all(fake_target.join("target").join("debug")).unwrap();

        let js_proj = root.join("web-app");
        fs::create_dir_all(js_proj.join("node_modules")).unwrap();
        fs::create_dir_all(js_proj.join(".next")).unwrap();
        fs::create_dir_all(js_proj.join(".turbo")).unwrap();
        fs::create_dir_all(js_proj.join(".mastra").join("output")).unwrap();
        fs::create_dir_all(js_proj.join("dist")).unwrap();
        fs::create_dir_all(js_proj.join("build")).unwrap();
        fs::create_dir_all(js_proj.join("vendor")).unwrap();
        fs::write(js_proj.join("package.json"), "{}").unwrap();

        let py_proj = root.join("py-app");
        fs::create_dir_all(py_proj.join(".venv")).unwrap();
        fs::write(
            py_proj.join(".venv").join("pyvenv.cfg"),
            "home = /usr/bin\n",
        )
        .unwrap();
        fs::create_dir_all(py_proj.join("venv")).unwrap();

        let config = DevScanConfig::default();
        let items = detect_projects(&test_env(root.clone()), &config);

        let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
        assert!(titles.contains(&"rust-app / target"), "{titles:?}");
        assert!(!titles.contains(&"docs / target"), "{titles:?}");
        assert!(titles.contains(&"web-app / node_modules"), "{titles:?}");
        assert!(titles.contains(&"web-app / .next"), "{titles:?}");
        assert!(titles.contains(&"web-app / .turbo"), "{titles:?}");
        assert!(titles.contains(&"web-app / .mastra/output"), "{titles:?}");
        assert!(titles.contains(&"py-app / .venv"), "{titles:?}");
        assert!(!titles.contains(&"py-app / venv"), "{titles:?}");
        assert_eq!(items.len(), 6, "{titles:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_linked_worktree_and_stops_recursing() {
        let root = make_temp_dir("worktree");
        let wt = root.join("my-wt");
        fs::create_dir_all(wt.join("target").join("debug")).unwrap();
        fs::write(wt.join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(wt.join(".git"), "gitdir: /repo/.git/worktrees/my-wt\n").unwrap();

        let normal_repo = root.join("normal-repo");
        fs::create_dir_all(normal_repo.join(".git")).unwrap();
        fs::create_dir_all(normal_repo.join("node_modules")).unwrap();
        fs::write(normal_repo.join("package.json"), "{}").unwrap();

        let items = detect_projects(&test_env(root.clone()), &DevScanConfig::default());
        assert_eq!(items.len(), 2, "{items:?}");

        let wt_item = items
            .iter()
            .find(|item| item.kind == DevItemKind::GitWorktree)
            .unwrap();
        assert_eq!(wt_item.title, "my-wt (worktree)");
        assert_eq!(wt_item.safety, DevSafety::Command);
        assert_eq!(wt_item.reclaimable, ReclaimableSize::NotApplicable);
        assert!(
            wt_item
                .command
                .as_deref()
                .is_some_and(|cmd| cmd.starts_with("git worktree remove "))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discovers_t3_scratch_and_deduplicates_overlapping_roots() {
        let root = make_temp_dir("t3");
        let scratch_proj = root.join(".t3").join("scratch").join("demo");
        fs::create_dir_all(scratch_proj.join("target").join("release")).unwrap();
        fs::write(scratch_proj.join("Cargo.toml"), "[package]\n").unwrap();

        let config = DevScanConfig {
            extra_project_roots: vec![root.join(".t3").join("scratch")],
            ..DevScanConfig::default()
        };
        let items = detect_projects(&test_env(root.clone()), &config);
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].title, "T3 scratch: demo / target");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_home_library_and_arbitrary_hidden_dirs() {
        let root = make_temp_dir("skip");
        let lib_proj = root.join("Library").join("proj");
        fs::create_dir_all(lib_proj.join("node_modules")).unwrap();
        fs::write(lib_proj.join("package.json"), "{}").unwrap();

        let hidden_proj = root.join(".cache").join("proj");
        fs::create_dir_all(hidden_proj.join("node_modules")).unwrap();
        fs::write(hidden_proj.join("package.json"), "{}").unwrap();

        let items = detect_projects(&test_env(root.clone()), &DevScanConfig::default());
        assert!(items.is_empty(), "{items:?}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn does_not_recurse_inside_detected_artifact_dirs() {
        let root = make_temp_dir("no-recurse");
        let proj = root.join("app");
        fs::create_dir_all(
            proj.join("node_modules")
                .join("nested")
                .join("node_modules"),
        )
        .unwrap();
        fs::write(proj.join("package.json"), "{}").unwrap();
        fs::write(
            proj.join("node_modules")
                .join("nested")
                .join("package.json"),
            "{}",
        )
        .unwrap();

        let items = detect_projects(&test_env(root.clone()), &DevScanConfig::default());
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].title, "app / node_modules");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn respects_max_depth() {
        let root = make_temp_dir("depth");
        let mut deep = root.clone();
        for i in 1..=8 {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(deep.join("node_modules")).unwrap();
        fs::write(deep.join("package.json"), "{}").unwrap();

        let too_deep = deep.join("d9");
        fs::create_dir_all(too_deep.join("node_modules")).unwrap();
        fs::write(too_deep.join("package.json"), "{}").unwrap();

        let items = detect_projects(&test_env(root.clone()), &DevScanConfig::default());
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].title, "d8 / node_modules");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn ignores_symlinked_artifact_and_mastra_parent() {
        use std::os::unix::fs::symlink;

        let root = make_temp_dir("symlink");
        let outside = make_temp_dir("outside");
        fs::create_dir_all(outside.join("output")).unwrap();

        let proj = root.join("app");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("package.json"), "{}").unwrap();
        symlink(&outside, proj.join("node_modules")).unwrap();
        symlink(&outside, proj.join(".mastra")).unwrap();

        let items = detect_projects(&test_env(root.clone()), &DevScanConfig::default());
        assert!(items.is_empty(), "{items:?}");

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }
}
