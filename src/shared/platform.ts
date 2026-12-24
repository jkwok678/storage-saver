export type Os = "macos" | "windows";

type Crumb = { label: string; path: string };

export type Platform = {
  os: Os;
  /** Where the app opens. */
  startPath: string;
  /** The virtual top level that lists volumes instead of folders. */
  rootPath: string;
  rootLabel: string;
  machine: string;
  fileManager: string;
  trashName: string;
  /** Where "Move to" sends an item, phrased for a tooltip. */
  trashTarget: string;
  enterKey: string;
  shortcutLabel: string;
  starterPrompts: string[];
  pathKey: (path: string) => string;
  isSettingsShortcut: (event: KeyboardEvent) => boolean;
  breadcrumbs: (path: string) => Crumb[];
  parentPath: (path: string) => string;
  /** Whether `path` is `ancestor` or sits somewhere inside it. */
  isWithin: (path: string, ancestor: string) => boolean;
  isVolumeRoot: (path: string) => boolean;
  /** Whether `path` is `rootPath`. */
  isVirtualRoot: (path: string) => boolean;
  /** The volume root that holds `path`. */
  volumeOf: (path: string) => string;
  /** Accessible name of the capacity meter for the volume at `volume`. */
  diskLabel: (volume: string) => string;
  /** What Largest Files scans while the user is viewing `path`. */
  largestRoot: (path: string) => string;
  /** Names what a scan of `root` covers, as in "Scanning this Mac". */
  scanTarget: (root: string) => string;
  restoreHint: (putBack: boolean) => string;
};

const COMMON_PROMPTS = [
  "What can I safely delete right now to free up space?",
  "Analyze the current folder and tell me what is taking space",
  "Explain my largest files and what can be cleaned up",
];

/** The name of the macOS drive mounted at `volume`. */
const macVolumeName = (volume: string) =>
  volume === "/" ? "Boot Disk" : volume.slice(volume.lastIndexOf("/") + 1);

const MAC: Platform = {
  os: "macos",
  startPath: "/",
  rootPath: "",
  rootLabel: "This Mac",
  machine: "Mac",
  fileManager: "Finder",
  trashName: "Trash",
  trashTarget: "macOS Trash",
  enterKey: "Return",
  shortcutLabel: "⌘,",
  starterPrompts: [...COMMON_PROMPTS, "Find developer caches, DerivedData, and build artifacts"],
  pathKey: (path) => path,
  isSettingsShortcut: (event) =>
    event.metaKey && !event.ctrlKey && !event.altKey && event.key === ",",
  breadcrumbs(path) {
    const crumbs = [{ label: MAC.rootLabel, path: "" }];
    if (path === "") return crumbs;
    const volume = MAC.volumeOf(path);
    crumbs.push({ label: macVolumeName(volume), path: volume });
    let current = volume === "/" ? "" : volume;
    for (const part of path.slice(volume.length).split("/").filter(Boolean)) {
      current += `/${part}`;
      crumbs.push({ label: part, path: current });
    }
    return crumbs;
  },
  parentPath(path) {
    if (path === "" || MAC.isVolumeRoot(path)) return "";
    const slash = path.lastIndexOf("/");
    return slash <= 0 ? "/" : path.slice(0, slash);
  },
  isWithin(path, ancestor) {
    if (ancestor === "") return true;
    if (ancestor === "/") return MAC.volumeOf(path) === "/";
    return path === ancestor || path.startsWith(`${ancestor}/`);
  },
  isVolumeRoot: (path) => path !== "" && path === MAC.volumeOf(path),
  isVirtualRoot: (path) => path === "",
  volumeOf: (path) => (path === "" ? "" : (/^\/Volumes\/[^/]+/.exec(path)?.[0] ?? "/")),
  diskLabel(volume) {
    if (volume === "") return "This Mac disk usage";
    return volume === "/" ? "Boot disk usage" : `Disk usage of ${macVolumeName(volume)}`;
  },
  // External drives can be slow and macOS asks before an app reads one, so the drive in view is
  // scanned alone. This Mac scans them all.
  largestRoot: (path) => MAC.volumeOf(path),
  scanTarget: (root) => (root === "" || root === "/" ? "this Mac" : macVolumeName(root)),
  restoreHint: (putBack) =>
    putBack
      ? "Restore it with Put Back in Finder."
      : "Put Back is unavailable: allow Storage Saver to control Finder in System Settings › Privacy & Security › Automation.",
};

const DRIVE_ROOT = /^[A-Za-z]:\\$/;

function normalizeWindowsPath(path: string): string {
  const slashed = path.replace(/\//g, "\\");
  if (/^[A-Za-z]:\\+$/.test(slashed)) return `${slashed.slice(0, 2)}\\`;
  return slashed.replace(/\\+$/, "");
}

const WINDOWS: Platform = {
  os: "windows",
  startPath: "",
  rootPath: "",
  rootLabel: "This PC",
  machine: "PC",
  fileManager: "File Explorer",
  trashName: "Recycle Bin",
  trashTarget: "the Recycle Bin",
  enterKey: "Enter",
  shortcutLabel: "Ctrl+,",
  starterPrompts: [...COMMON_PROMPTS, "Find developer caches, temp files, and build artifacts"],
  pathKey: (path) => normalizeWindowsPath(path).toLowerCase(),
  isSettingsShortcut: (event) =>
    event.ctrlKey && !event.altKey && !event.metaKey && event.key === ",",
  breadcrumbs(path) {
    const crumbs = [{ label: WINDOWS.rootLabel, path: "" }];
    let current = "";
    for (const part of path.split("\\").filter(Boolean)) {
      current = current === "" ? `${part}\\` : `${current.replace(/\\$/, "")}\\${part}`;
      crumbs.push({ label: part, path: current });
    }
    return crumbs;
  },
  parentPath(path) {
    const normalized = normalizeWindowsPath(path);
    if (normalized === "" || DRIVE_ROOT.test(normalized)) return "";
    const slash = normalized.lastIndexOf("\\");
    if (slash < 0) return "";
    const parent = normalized.slice(0, slash);
    return parent.endsWith(":") ? `${parent}\\` : parent;
  },
  isWithin(path, ancestor) {
    const lower = WINDOWS.pathKey(path);
    const base = WINDOWS.pathKey(ancestor);
    if (base === "") return true;
    if (base.endsWith("\\")) return lower.startsWith(base);
    return lower === base || lower.startsWith(`${base}\\`);
  },
  isVolumeRoot: (path) => DRIVE_ROOT.test(path),
  isVirtualRoot: (path) => path === "",
  volumeOf: (path) => (/^[A-Za-z]:/.test(path) ? `${path[0].toUpperCase()}:\\` : ""),
  diskLabel: (volume) =>
    volume === "" ? "This PC disk usage" : `Disk usage of ${volume.replace(/\\$/, "")}`,
  largestRoot: () => "",
  scanTarget: () => "this PC",
  restoreHint: (putBack) =>
    putBack
      ? "Restore it from the Recycle Bin."
      : "Restoring is unavailable: this item could not be placed in the Recycle Bin with its restore information.",
};

/** The platform the app runs on, read from the user agent on each call. */
export function platform(): Platform {
  return /Windows/.test(navigator.userAgent) ? WINDOWS : MAC;
}
