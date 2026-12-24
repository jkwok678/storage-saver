//! Folder listings to chart slices.

use std::collections::HashMap;
use std::f64::consts::TAU;

use gpui_kit::{Hsla, hsla};
use storage_saver_core::scan::ChildEntry;

use super::geometry::MAX_RINGS;
use crate::format::{format_bytes, percent_of_parent};
use crate::paths::Os;

/// Folders smaller than this share of their parent are drawn together as Other.
const OTHER_THRESHOLD: f64 = 0.005;

pub type Listings = HashMap<String, Vec<ChildEntry>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliceKind {
    Folder,
    /// Every file directly inside a folder.
    Files,
    /// Folders too small to draw on their own.
    Other,
    Free,
}

#[derive(Clone, Debug)]
pub struct LayoutNode {
    /// Unique in the chart: the path, or a made-up name for a slice that has none.
    pub id: String,
    pub name: String,
    /// Set for folders only.
    pub path: Option<String>,
    pub depth: usize,
    pub start: f32,
    pub end: f32,
    pub bytes: Option<u64>,
    pub parent_bytes: u64,
    pub kind: SliceKind,
    /// Hue of the top-level folder this one is inside, in degrees.
    pub hue: Option<u32>,
    pub pending: bool,
    pub clickable: bool,
}

impl LayoutNode {
    pub fn label(&self) -> String {
        match self.bytes {
            _ if self.pending => format!("{}, measuring", self.name),
            None => self.name.clone(),
            Some(bytes) => format!(
                "{}, {}, {} of parent",
                self.name,
                format_bytes(bytes),
                percent_of_parent(bytes, self.parent_bytes)
            ),
        }
    }
}

struct Slice {
    id: String,
    name: String,
    path: Option<String>,
    kind: SliceKind,
    bytes: Option<u64>,
    /// Share of the parent's sweep. Differs from `bytes` while a folder is being measured.
    weight: f64,
    pending: bool,
    failed: bool,
}

impl Slice {
    fn folder(entry: &ChildEntry) -> Self {
        let pending = entry.bytes.is_none() && entry.error.is_none();
        Self {
            id: entry.path.clone(),
            name: entry.name.clone(),
            path: Some(entry.path.clone()),
            kind: SliceKind::Folder,
            bytes: entry.bytes,
            weight: if pending {
                1.0
            } else {
                entry.bytes.unwrap_or(0) as f64
            },
            pending,
            failed: entry.error.is_some(),
        }
    }

    fn summary(listing: &str, kind: SliceKind, name: &str, bytes: u64) -> Self {
        Self {
            id: format!("{listing}::{kind:?}"),
            name: name.into(),
            path: None,
            kind,
            bytes: Some(bytes),
            weight: bytes as f64,
            pending: false,
            failed: false,
        }
    }

    fn is_small(&self, total: f64) -> bool {
        !self.pending && !self.failed && self.weight / total < OTHER_THRESHOLD
    }
}

pub fn total_bytes(entries: &[ChildEntry]) -> u64 {
    entries.iter().filter_map(|entry| entry.bytes).sum()
}

/// The slices of one folder, and the bytes they add up to.
fn slices(listing: &str, entries: &[ChildEntry], free: Option<u64>) -> (Vec<Slice>, u64) {
    let (dirs, files): (Vec<_>, Vec<_>) = entries.iter().partition(|entry| entry.is_dir);
    let file_bytes: u64 = files.iter().filter_map(|entry| entry.bytes).sum();
    let show_files = file_bytes > 0 || (!files.is_empty() && dirs.is_empty());
    let mut folders: Vec<Slice> = dirs.into_iter().map(Slice::folder).collect();

    let known = folders.iter().map(|folder| folder.weight).sum::<f64>()
        + file_bytes as f64
        + free.unwrap_or(0) as f64;

    // Nothing has a size, so draw equal placeholders.
    if known == 0.0 {
        if show_files {
            folders.push(Slice::summary(listing, SliceKind::Files, "Files", 0));
        }
        for slice in &mut folders {
            slice.weight = 1.0;
            slice.pending = true;
        }
        return (folders, 0);
    }

    let (small, mut slices): (Vec<_>, Vec<_>) = folders
        .into_iter()
        .partition(|folder| folder.is_small(known));
    slices.sort_by_cached_key(|slice| slice.name.to_lowercase());
    slices.sort_by(|a, b| b.weight.total_cmp(&a.weight));

    if show_files {
        slices.push(Slice::summary(
            listing,
            SliceKind::Files,
            "Files",
            file_bytes,
        ));
    }
    if !small.is_empty() {
        let bytes = small.iter().filter_map(|folder| folder.bytes).sum();
        slices.push(Slice::summary(listing, SliceKind::Other, "Other", bytes));
    }
    if let Some(free) = free {
        slices.push(Slice::summary(listing, SliceKind::Free, "Free space", free));
    }
    (slices, total_bytes(entries) + free.unwrap_or(0))
}

struct Span<'a> {
    path: &'a str,
    entries: &'a [ChildEntry],
    start: f64,
    end: f64,
    depth: usize,
    free: Option<u64>,
    hue: Option<u32>,
}

/// Slices for `root` and the listed folders inside it. `available` adds free space when
/// `root` is a whole volume.
pub fn layout_sunburst(
    os: Os,
    root: &str,
    listings: &Listings,
    available: Option<u64>,
) -> Vec<LayoutNode> {
    let mut nodes = Vec::new();
    if let Some(entries) = listings.get(root).filter(|entries| !entries.is_empty()) {
        let span = Span {
            path: root,
            entries,
            start: 0.0,
            end: TAU,
            depth: 0,
            free: available.filter(|_| os.is_volume_root(root)),
            hue: None,
        };
        layout_span(listings, span, &mut nodes);
    }
    nodes
}

fn layout_span(listings: &Listings, span: Span, nodes: &mut Vec<LayoutNode>) {
    let (slices, parent_bytes) = slices(span.path, span.entries, span.free);
    let total: f64 = slices.iter().map(|slice| slice.weight).sum();
    let mut start = span.start;
    for slice in slices {
        let end = start + slice.weight / total * (span.end - span.start);
        let hue = match slice.kind {
            SliceKind::Folder if span.depth == 0 => Some(hue_from_name(&slice.name)),
            SliceKind::Folder => span.hue,
            _ => None,
        };
        let children = slice
            .path
            .as_deref()
            .filter(|_| span.depth + 1 < MAX_RINGS)
            .and_then(|path| listings.get_key_value(path));

        nodes.push(LayoutNode {
            id: slice.id,
            name: slice.name,
            path: slice.path,
            depth: span.depth,
            start: start as f32,
            end: end as f32,
            bytes: slice.bytes,
            parent_bytes,
            kind: slice.kind,
            hue,
            pending: slice.pending,
            clickable: slice.kind == SliceKind::Folder && !slice.failed,
        });

        if let Some((path, entries)) = children {
            let span = Span {
                path,
                entries,
                start,
                end,
                depth: span.depth + 1,
                free: None,
                hue,
            };
            layout_span(listings, span, nodes);
        }
        start = end;
    }
}

/// The same name always gets the same hue, 0 to 359.
fn hue_from_name(name: &str) -> u32 {
    let hash = name.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    });
    hash.rem_euclid(360) as u32
}

/// Paler with each ring outwards.
pub fn folder_color(hue: u32, depth: usize) -> Hsla {
    let depth = depth as f32;
    hsla(
        hue as f32 / 360.0,
        (0.62 - 0.06 * depth).max(0.0),
        (0.54 + 0.07 * depth).min(1.0),
        1.0,
    )
}
