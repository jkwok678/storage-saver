//! A compact picture of known disk usage for the AI advisor.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::directory::fill_stored_sizes;
use super::listing::{
    allocated_bytes, is_real_dir, list_children, modified_secs, read_disk_summary,
};
use super::lock;
use super::tree::Tree;
use super::types::{SnapshotItem, StorageSnapshot};
use super::walk::measure_tree;
use super::{STORED, STORED_LARGEST};

/// Gather a structured snapshot of known disk usage, current directory items, stored tree folders,
/// largest files, and common user cache/cleanup locations.
pub fn storage_snapshot(current_path: Option<&str>) -> StorageSnapshot {
    let disk = read_disk_summary().ok();
    let current_path_str = current_path.map(ToOwned::to_owned);

    let mut current_items = Vec::new();
    let mut current_unmeasured = 0;
    if let Some(dir_str) = current_path {
        let dir = Path::new(dir_str);
        if let Ok(mut children) = list_children(dir) {
            let _ = fill_stored_sizes(&STORED, dir, &mut children, false);
            for child in children {
                if let Some(bytes) = child.bytes {
                    current_items.push(SnapshotItem {
                        path: child.path,
                        name: child.name,
                        is_dir: child.is_dir,
                        bytes,
                        own_bytes: if child.is_dir { 0 } else { bytes },
                        modified: child.modified,
                    });
                } else {
                    current_unmeasured += 1;
                }
            }
            current_items.sort_by_key(|item| Reverse(item.bytes));
            current_items.truncate(35);
        }
    }

    let (scanned_root, mut top_folders, mut dense_folders) = {
        let guard = lock(&STORED);
        match guard.as_ref() {
            Some(tree) => (
                Some(tree.root.to_string_lossy().into_owned()),
                top_folders(tree, 40),
                ranked_folders(tree, 25, 10 * 1024 * 1024, |id| tree.nodes[id as usize].own),
            ),
            None => (None, Vec::new(), Vec::new()),
        }
    };

    let mut largest_files: Vec<SnapshotItem> = lock(&STORED_LARGEST)
        .iter()
        .take(40)
        .map(|file| SnapshotItem {
            path: file.path.clone(),
            name: file.name.clone(),
            is_dir: false,
            bytes: file.bytes,
            own_bytes: file.bytes,
            modified: None,
        })
        .collect();
    // Read once the locks are released, so a slow disk does not hold up a scan.
    for item in top_folders
        .iter_mut()
        .chain(&mut dense_folders)
        .chain(&mut largest_files)
    {
        item.modified = modified_at(Path::new(&item.path));
    }

    let mut notable_locations = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        let home_path = PathBuf::from(&home);
        let candidates = [
            "Library/Caches",
            "Downloads",
            ".Trash",
            "Library/Logs",
            "Library/Developer/Xcode/DerivedData",
            "Library/Developer/CoreSimulator",
            "Library/Application Support",
            "Library/Containers",
            ".npm",
            ".cargo/registry",
            ".cache",
        ];
        for rel in candidates {
            let candidate = home_path.join(rel);
            if !candidate.exists() {
                continue;
            }
            let known_bytes = {
                let guard = lock(&STORED);
                guard
                    .as_ref()
                    .and_then(|tree| tree.find(&candidate).and_then(|id| tree.size_of(id).ok()))
            };
            let bytes = known_bytes.or_else(|| {
                if matches!(
                    rel,
                    ".Trash"
                        | "Library/Caches"
                        | "Library/Logs"
                        | "Library/Developer/Xcode/DerivedData"
                        | ".npm"
                        | ".cargo/registry"
                        | ".cache"
                ) {
                    measure_tree(&candidate, None, &Arc::default())
                        .ok()
                        .and_then(|t| t.size_of(0).ok())
                } else {
                    None
                }
            });
            if let Some(bytes) = bytes
                && bytes > 0
            {
                notable_locations.push(SnapshotItem {
                    path: candidate.to_string_lossy().into_owned(),
                    name: format!("~/{rel}"),
                    is_dir: true,
                    bytes,
                    own_bytes: 0,
                    modified: modified_at(&candidate),
                });
            }
        }
        notable_locations.sort_by_key(|item| Reverse(item.bytes));
    }

    StorageSnapshot {
        disk,
        current_path: current_path_str,
        current_items,
        current_unmeasured,
        scanned_root,
        top_folders,
        dense_folders,
        largest_files,
        notable_locations,
    }
}

fn modified_at(path: &Path) -> Option<u64> {
    modified_secs(&fs::symlink_metadata(path).ok()?)
}

/// The `limit` largest folders by total, leaving out those that only wrap one big subfolder.
/// `/Users` and `/Users/me` would otherwise take up places while saying nothing new.
pub(super) fn top_folders(tree: &Tree, limit: usize) -> Vec<SnapshotItem> {
    let largest_child = tree.largest_child_totals();
    ranked_folders(tree, limit, 0, |id| {
        let total = tree.nodes[id as usize].total;
        let is_wrapper = largest_child[id as usize] > total / 10 * 9;
        if is_wrapper { 0 } else { total }
    })
}

/// The `limit` folders with the most `key` bytes above `min`. A whole-disk tree holds millions of
/// folders, so paths are built only for the ones kept.
pub(super) fn ranked_folders(
    tree: &Tree,
    limit: usize,
    min: u64,
    key: impl Fn(u32) -> u64,
) -> Vec<SnapshotItem> {
    let skip_root = tree.root == Path::new("/");
    let mut ids: Vec<u32> = (0..tree.nodes.len() as u32)
        .filter(|&id| !(id == 0 && skip_root) && key(id) > min)
        .collect();
    let by_size = |id: &u32| Reverse(key(*id));
    if ids.len() > limit {
        ids.select_nth_unstable_by_key(limit, by_size);
        ids.truncate(limit);
    }
    ids.sort_unstable_by_key(by_size);
    ids.into_iter()
        .map(|id| {
            let node = &tree.nodes[id as usize];
            let path = tree.path_of(id);
            let name = if id == 0 {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned())
            } else {
                node.name.to_string()
            };
            SnapshotItem {
                path: path.to_string_lossy().into_owned(),
                name,
                is_dir: true,
                bytes: node.total,
                own_bytes: node.own,
                modified: None,
            }
        })
        .collect()
}

/// Inspect a path on disk, returning `(allocated_bytes, is_dir)` if it exists.
pub fn inspect_path_size(path: &Path) -> Option<(u64, bool)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let is_dir = is_real_dir(&metadata.file_type());
    if !is_dir {
        let bytes = if metadata.is_file() {
            allocated_bytes(&metadata)
        } else {
            0
        };
        return Some((bytes, false));
    }
    {
        let guard = lock(&STORED);
        if let Some(tree) = guard.as_ref()
            && let Some(id) = tree.find(path)
            && let Ok(bytes) = tree.size_of(id)
        {
            return Some((bytes, true));
        }
    }
    let tree = measure_tree(path, None, &Arc::default()).ok()?;
    let bytes = tree.size_of(0).unwrap_or(0);
    Some((bytes, true))
}
