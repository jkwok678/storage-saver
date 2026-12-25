# Disk Map (sunburst) — Design

**Feature slug:** `disk-sunburst`  
**Requirements:** `docs/requirements/disk-sunburst.md`  
**Status:** Implemented (Rust / GPUI)

Locked open questions: tab label **Disk Map**; **4 rings** (depth 0–3); unique **hue per top-level folder**, tinted children; **right-click → Reveal in Finder / Explorer**; files-only folder → **one unlabelled aggregate arc**; scans **lazy, one ring at a time** via `FolderScan`; centre label **always visible**.

---

## Approach summary

The `diskmap` module (`crates/app/src/diskmap/`) renders a 4-ring sunburst chart in GPUI from the existing one-level `scan_directory` stream in `crates/core/src/scan/`. `SunburstScan` scans the chart root first (via the shared `FolderScan` helper used by Browse), then **serially** lists each visible folder child with `refresh: false` so nested rings fill from the backend `STORED` tree without a new core scan API. Pure functions turn the listing map into annular slice paths: Other grouping at 0.5% of parent, a Free-space arc on volume roots, files rolled into one unlabelled aggregate, and pending slices rendered distinctly until bytes arrive. Geometry is first-principles polar math in chart units (`100 × 100`). Click / Enter / breadcrumb all update the shared browse path in app state.

---

## Alternatives considered

- **Third-party charting library** — rejected. The chart is one custom widget; polar arcs are straightforward math with no extra dependency.
- **New multi-level scan API returning N levels** — rejected by NFR-6. Nested data is already inside `STORED` after the root walk; extra single-level listings are enough.
- **Concurrent `scan_directory` for each child** — rejected. `SCAN_GENERATION` is global (“latest scan wins”); a second scan cancels the first walk. Child listings must be queued.
- **Reuse Browse's listing state directly** — rejected. Browse is one level and resets entries when changing paths, which would flash outer rings. Disk Map owns a path → listing map.

---

## Constraints from the current stack

`scan_directory` lists one folder, fills sizes from `STORED` when present, and walks only missing folders. `measure_tree` records **every nested folder** under those children, then `store_scan` grafts them. So after the chart-root scan **completes**, a child `scan_directory(path, refresh: false)` is a directory read + cache lookup, not a second walk.

`SCAN_GENERATION` in `crates/core/src/scan/mod.rs` is process-global. Starting a child scan while the root is still walking would abort that walk. **Never enqueue child listings until the parent job's `Done`.** Serialize every scan.

Browse replaces its entry list whenever the requested path changes. Disk Map must not reuse that state directly for the tree; it uses the shared `FolderScan` helper (`crates/app/src/folder_scan.rs`) and owns its own `Listings` map (`HashMap<String, Vec<ChildEntry>>`).

Ring geometry is **fixed for 4 bands from the first paint**. Outer rings appear into reserved space; inner radii never jump (EC-4).

---

## Components

### `crates/app/src/diskmap/`

| File | Responsibility |
|---|---|
| `mod.rs` | Module wiring and `pub use view::DiskMapView`. |
| `geometry.rs` | Polar ↔ cartesian, annular slice polygons/paths, full-circle handling, fixed 4-band radii (`MAX_RINGS`). |
| `layout.rs` | Listings → `LayoutNode` values: Other group, files aggregate, free space, pending weights, deterministic hue from folder name, child tint, depth cap, labels. |
| `scan.rs` | `SunburstScan`: serial BFS queue (`VecDeque`), `Listings` map, event batching, generation/task cancellation. |
| `chart.rs` | GPUI sunburst rendering, centre label, tooltip, keyboard/pointer/right-click handling. |
| `view.rs` | `DiskMapView`: breadcrumbs, Refresh, status, error/empty states, path and trash handling. |
| `tests.rs` | Unit and GPUI view/chart tests. |

### Shared modules

| File | Responsibility |
|---|---|
| `crates/app/src/folder_scan.rs` | Shared `FolderScan`: starts/stops one `scan_directory` stream and delivers batched `ScanEvent`s. Used by both `browse::scan` and `diskmap::scan`. |
| `crates/app/src/browse/scan.rs` | Browse view scan state built on `FolderScan`. |
| `crates/app/src/format.rs` | `format_bytes` and `percent_of_parent`. |
| `crates/app/src/state.rs` / `crates/app/src/shell.rs` | Shared view selection and current path plumbing across Browse, Disk Map, and AI Advisor. |

No new commands or scan APIs in `crates/core`.

---

## Interfaces

### Shared scan helper

`crates/app/src/folder_scan.rs` exposes `FolderScan::start(backend, path, refresh, cx)` returning a stream of batched `ScanEvent`s. Dropping a `FolderScan` or its hosting `Task` cancels the walk.

### Sunburst scanner (`crates/app/src/diskmap/scan.rs`)

`SunburstScan` holds `listings: Listings`, `scanning`, `root_scanning`, `error`, and the active `task: Option<Task<()>>`. Calling `start(root, refresh, cx)` replaces any running task (keeping the existing root listing visible until the new listing arrives) and processes jobs serially from a `VecDeque`.

Nested jobs always use `refresh: false`. After a job's `Done`, `SunburstScan` groups that listing and enqueues each `folder` child with `depth + 1` only if `depth + 1 < MAX_RINGS` (4) **and** the child's sweep around the **full circle** is `>= MIN_EXPAND_TURN` (`2.0 / 360.0`). Skip Other, files, free, errors, and `bytes.is_none()`.

### Layout (`crates/app/src/diskmap/layout.rs`)

Key constants and types:
- `MAX_RINGS = 4`
- `OTHER_THRESHOLD = 0.005`
- `SliceKind`: `Folder`, `Files`, `Other`, `Free`
- `Listings = HashMap<String, Vec<ChildEntry>>`
- `LayoutNode`: `id`, `name`, `path: Option<String>`, `depth`, `start`, `end`, `bytes: Option<u64>`, `parent_bytes: u64`, `kind: SliceKind`, `hue: Option<u32>`, `pending: bool`, `clickable: bool`
- `LayoutNode::label(&self) -> String`: accessible description (name, formatted bytes, percent of parent; or `"measuring"` when pending)

### Geometry (`crates/app/src/diskmap/geometry.rs`)

Chart coordinates use a `100 × 100` square centred at `(50, 50)`. Angles start at 12 o'clock and run clockwise. Four ring bands are fixed from the first paint so inner radii never shift as outer rings populate.

### Colour (`crates/app/src/diskmap/layout.rs`)

Ring-0 folders receive a deterministic hue (`0..360`) derived from the folder name. Descendants inherit the ring-0 ancestor hue with adjusted saturation/lightness (`Hsla`) that adapts to the active GPUI theme (light and dark). Other, free, and files slices use neutral theme colors.

---

## Data model

No schema changes or migrations.

Frontend-only map in `SunburstScan`:

```rust
pub type Listings = HashMap<String, Vec<ChildEntry>>;
```

`ChildEntry` comes directly from `storage_saver_core::scan::ChildEntry`. Files never become layout folders. The files aggregate (`SliceKind::Files`), Other (`SliceKind::Other`), and Free space (`SliceKind::Free`) are synthetic slices with `path: None`.

**Trash:** if a trashed path is inside the chart root, re-scan `{ path: root, refresh: false }` (`STORED` already dropped it). If the chart root sits inside the trashed folder, zoom to the parent folder and update the shared path.

---

## Geometry, colour, Other, free space

### Grouping one listing (`groupListing`)

Inputs: `entries`, `parentSweep` (radians of the parent arc; `2π` at the chart root), `includeFree` (true only for chart root `/` with `available !== null`).

1. Split dirs vs files. Sum file `bytes ?? 0` → files aggregate if `> 0` or if there are files and **no** dirs (EC-3 / OQ-5: still emit one unlabelled arc even when all file bytes are 0, so the ring is not empty).
2. **Weight** of a dir: `bytes ?? 0`. Pending dirs (`bytes === null` and no error) stay **out of Other** and get a layout floor of `1` so they render as a sliver (FR-10). Errors with `bytes === 0` stay as their own non-clickable folder arc (no zoom), not Other.
3. `knownTotal = sum(weights of dirs + files aggregate) + (includeFree ? available : 0)`.
4. Other: every **non-pending** dir whose `weight / knownTotal < 0.005` (when `knownTotal > 0`) merges into one gray arc. Files aggregate is **not** merged into Other (OQ-5 wants it visible on files-only folders; mixed folders keep a distinct unlabelled slice).
5. Sort remaining folder arcs by weight descending, then name. Append files aggregate, Other, then Free space (free is last so it sits as a stable trailing wedge).
6. If `knownTotal === 0` and there is at least one child (EC-6): equal sweeps, all pending-styled. If there are zero children: **no nodes** (empty message is the view’s job, EC-2).

### Nesting

`layoutSunburst` walks the listing map recursively. A child’s angular span is `parentSweep * (childWeight / parentTotal)`. Missing listings produce no outer ring (lazy). Depth stops at 3. Bytes of deeper folders already sit in the ancestor’s `Entry.bytes`.

### Free space (FR-7, EC-7)

Only when `rootPath === "/"` and `available !== null`. Omit when `available` is null (do not draw 0 B). Not clickable. Label `"Free space"`. Sweep uses `available / knownTotal`.

### Centre (OQ-7)

Always-on HTML overlay in the hole, not SVG text:

- Name: `breadcrumbs(rootPath).at(-1).label` (“This Mac” at `/`).
- Size: `formatBytes(sum of root listing weights excluding free)`. While `rootScanning` and every child is still `bytes === null`, show “Measuring…”.
- Empty listing, not scanning, no error: replace the chart with “This folder is empty.” (same copy as Browse).

### Progressive paint (FR-9, FR-10, NFR-7, EC-4)

- First `Started` on the root writes the root listing and paints ring 0. Do **not** wait for `Done`.
- `Sized` events arrive in batches from `FolderScan` and patch that listing in place. Node `id`s are stable so slices update without remounting.
- Nested listings are **added** to the map, never replacing the root array with an empty list.
- Path change or Refresh: cancel the prior scan task, drop nested keys, keep showing the previous root ring until the new `Started` (avoids a blank flash), then replace the root listing.
- Hover/focus uses theme styling without animating geometry.

---

## Interactions

| Input | Behaviour |
|---|---|
| Hover | Tooltip: name, `format_bytes`, `percent_of_parent` (AC-4). Pending: “Measuring…”. Other: “Other” + combined size. |
| Click / Enter / Space | `SliceKind::Folder && clickable` → update shared path and start `{ path, refresh: false }`. |
| Breadcrumb | Same `crumbs` segments as Browse. Current crumb is text; ancestors are clickable. |
| Refresh | `start(root, true, cx)`. Disabled while `scanning`. Nested follow-up jobs stay `refresh: false`. |
| Right-click | Reveal the folder path in Finder / Explorer (OQ-4). Failures go to the status line. Ignore Other / files / free. |
| Tab | Each clickable slice is focusable and carries the description from `LayoutNode::label()`. |

---

## Error handling & edge cases

| ID | Handling |
|---|---|
| EC-1 | Root scan error replaces the chart, styled with the error theme color. Nested listing failures: skip that outer ring, keep the parent arc. |
| EC-2 | Zero children, not scanning, no error → “This folder is empty.” No arcs. |
| EC-3 / OQ-5 | No dirs, only files → one unlabelled `SliceKind::Files` arc (tooltip/label `"Files"`). Not clickable. |
| EC-4 | Batched updates; stable ids; do not clear listings on nested jobs. |
| EC-5 | Full-circle sweeps render cleanly without clipping or degeneration. |
| EC-6 | All weights 0 → equal placeholder ring, pending style. No division by zero. |
| EC-7 | `available` is `None` → no free arc. |
| EC-9 | `MAX_RINGS = 4`; deeper bytes stay in the ancestor. |
| EC-10 | Dropping the previous `Task` cancels the stale stream; the next `scan_directory` bumps `SCAN_GENERATION`. |
| Rapid nested enqueue | One in-flight scan. Queue is a FIFO `VecDeque`. Path change clears the queue except the new root job. |

---

## Implementation summary

1. **Shared `FolderScan`** (`crates/app/src/folder_scan.rs`) — single-level scan stream reused by Browse and Disk Map. *(enables NFR-6 reuse)*
2. **Geometry** (`crates/app/src/diskmap/geometry.rs`) — polar math, empty sweep, full-circle handling, fixed 4-band radii. *(FR-2)*
3. **Layout & colours** (`crates/app/src/diskmap/layout.rs`) — deterministic hue, child tint, Other grouping, free space, files-only, pending floor, depth cap, labels. *(FR-2, FR-3, FR-4, FR-8, FR-15, OQ-2, OQ-3, OQ-5)*
4. **`SunburstScan`** (`crates/app/src/diskmap/scan.rs`) — serial `VecDeque` queue, task cancellation, batched event updates, expand cap `MIN_EXPAND_TURN`, `refresh: true` only on root. *(FR-9, FR-11, NFR-3, NFR-6, NFR-7, EC-4, EC-10, OQ-6)*
5. **`DiskMapView` & `chart.rs`** (`crates/app/src/diskmap/view.rs`, `chart.rs`) — breadcrumbs, Refresh, status, empty/error states, trash handling, tooltip, focus/keyboard zoom, right-click reveal. *(FR-1, FR-4, FR-5, FR-6, FR-11, FR-12, FR-13, FR-14, FR-15, OQ-1, OQ-4, OQ-7)*

---

## Testing strategy

All tests live in `crates/app/src/diskmap/tests.rs` and run with `cargo test -p storage-saver-gpui diskmap::`, covering:

- Geometry (polar math, full-circle, zero sweep, ring radii).
- Layout (deterministic hue, child tint, Other grouping, free space include/omit, files-only, mixed files+dirs, pending floor, empty, all-zero, depth cap 4, dominant 99% slice, 10k children under budget).
- `SunburstScan` (root then serial children, cancellation on path change, `refresh` flag, listings preserved across updates).
- View and chart interactions via GPUI test support (tooltip, click/keyboard zoom, breadcrumbs, empty/error states, reveal action).

---

## Risks

| Risk | Mitigation |
|---|---|
| Nested `scan_directory` cancels the root walk | Enqueue children only after parent Done; one in-flight scan. |
| Thousands of child listings | Expand only folders with `≥ 2°` of the **full** circle; Other already caps per-parent clutter. |
| Inner rings jump when outer rings load | Fixed 4-band radii from paint one. |
| Refresh looks empty | Keep last root ring until new `Started`; drop only nested keys. |
| Hash hues collide | Acceptable; FR-3 requires stability, not uniqueness. |
| 10k-child layout budget | Other grouping is O(n) before drawing. |

---

## FR coverage

| FR | Module |
|---|---|
| FR-1 Disk Map tab | `shell.rs`, `state.rs` |
| FR-2 sunburst rings | `geometry.rs`, `layout.rs`, `chart.rs` |
| FR-3 deterministic colour | `layout.rs` |
| FR-4 tooltip | `chart.rs`, `format.rs` |
| FR-5 click to zoom / shared path | `chart.rs`, `view.rs` |
| FR-6 breadcrumbs | `view.rs`, `crumbs.rs` |
| FR-7 free space on volume root | `layout.rs`, `chart.rs` |
| FR-8 Other grouping | `layout.rs` |
| FR-9 partial scan | `scan.rs`, `chart.rs` |
| FR-10 pending appearance | `layout.rs`, `chart.rs` |
| FR-11 Refresh | `scan.rs`, `view.rs` |
| FR-12 shared path | `state.rs`, `view.rs` |
| FR-13 AI current path | `state.rs`, `shell.rs` |
| FR-14 keyboard | `chart.rs` |
| FR-15 accessible label | `layout.rs`, `chart.rs` |

NFR-1 native GPUI rendering; NFR-2 layout test; NFR-3/6 serial `FolderScan`; NFR-4 theme-driven colours; NFR-5 chart summary label; NFR-7 first paint on `Started`.
