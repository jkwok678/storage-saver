//! A compact picture of known disk usage for the AI advisor.

use std::cmp::Reverse;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use super::directory::fill_stored_sizes;
use super::listing::{is_real_dir, volume_listing};
use super::lock;
use super::tree::Tree;
use super::types::{ChildEntry, DiskSummary, SnapshotItem, StorageSnapshot};
use super::walk::measure_tree;
use super::{STORED, STORED_LARGEST, stored_for};
use crate::platform::{self, Notable, allocated_bytes, list_children};

/// Gather a structured snapshot of known disk usage, current directory items, stored tree folders,
/// largest files, and common user cache/cleanup locations.
pub fn storage_snapshot(current_path: Option<&str>) -> StorageSnapshot {
    let volumes = platform::volumes();
    let fully_scanned = volumes.iter().all(|volume| {
        lock(stored_for(&volume.path))
            .as_ref()
            .is_some_and(|tree| platform::paths_equal(&tree.root, &volume.path))
    });
    let volumes = volumes
        .into_iter()
        .filter(|volume| volume.error.is_none())
        .map(|volume| {
            let used = volume.total.saturating_sub(volume.available);
            let summary = DiskSummary {
                total: volume.total,
                available: volume.available,
                used,
            };
            (volume.label, summary)
        })
        .collect();
    let current_path_str = current_path.map(ToOwned::to_owned);

    let mut current_items = Vec::new();
    let mut current_unmeasured = 0;
    if let Some(children) = current_path.and_then(current_children) {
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

    let mut scanned_roots = Vec::new();
    let mut top_folders = Vec::new();
    let mut dense_folders = Vec::new();
    for slot in &STORED {
        if let Some(tree) = lock(slot).as_ref() {
            scanned_roots.push(tree.root.to_string_lossy().into_owned());
            top_folders.extend(ranked_totals(tree, 40));
            dense_folders.extend(ranked_folders(tree, 25, 10 * 1024 * 1024, |id| {
                tree.nodes[id as usize].own
            }));
        }
    }
    top_folders.sort_by_key(|item| Reverse(item.bytes));
    top_folders.truncate(40);
    dense_folders.sort_by_key(|item| Reverse(item.own_bytes));
    dense_folders.truncate(25);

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

    let mut notable_locations: Vec<SnapshotItem> = platform::notable_locations()
        .into_iter()
        .filter_map(notable_item)
        .collect();
    notable_locations.sort_by_key(|item| Reverse(item.bytes));

    StorageSnapshot {
        volumes,
        current_path: current_path_str,
        current_items,
        current_unmeasured,
        scanned_roots,
        fully_scanned,
        top_folders,
        dense_folders,
        largest_files,
        notable_locations,
    }
}

/// A cleanup location with its size, or `None` when it is missing, empty or not measured.
pub(super) fn notable_item(notable: Notable) -> Option<SnapshotItem> {
    if !notable.path.exists() {
        return None;
    }
    let bytes = notable
        .bytes
        .or_else(|| {
            let stored = lock(stored_for(&notable.path));
            let tree = stored.as_ref()?;
            tree.size_of(tree.find(&notable.path)?).ok()
        })
        .or_else(|| {
            if !notable.measure {
                return None;
            }
            let tree = measure_tree(&notable.path, None, &Arc::default()).ok()?;
            tree.size_of(0).ok()
        })
        .filter(|&bytes| bytes > 0)?;
    Some(SnapshotItem {
        path: notable.path.to_string_lossy().into_owned(),
        name: notable.label,
        is_dir: true,
        bytes,
        own_bytes: 0,
        modified: modified_at(&notable.path),
    })
}

/// What the viewed folder holds, with the sizes already known. The top level is the volumes.
fn current_children(dir_str: &str) -> Option<Vec<ChildEntry>> {
    if dir_str == platform::VIRTUAL_ROOT {
        return Some(volume_listing());
    }
    let dir = Path::new(dir_str);
    let mut children = list_children(dir).ok()?;
    let _ = fill_stored_sizes(stored_for(dir), dir, &mut children, false);
    Some(children)
}

/// Last modification time, in seconds since the Unix epoch.
fn modified_at(path: &Path) -> Option<u64> {
    let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// The `limit` largest folders by total, leaving out those that only wrap one big subfolder.
/// `/Users` and `/Users/me` would otherwise take up places while saying nothing new.
pub(super) fn ranked_totals(tree: &Tree, limit: usize) -> Vec<SnapshotItem> {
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
    let skip_root = platform::is_volume_root(&tree.root);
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
    let is_dir = is_real_dir(&metadata);
    if !is_dir {
        let bytes = if metadata.is_file() {
            allocated_bytes(path, &metadata)
        } else {
            0
        };
        return Some((bytes, false));
    }
    {
        let guard = lock(stored_for(path));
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
