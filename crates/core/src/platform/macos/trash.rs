//! Protected folders and moving items to the Trash through Finder.

use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::home_dir;
use super::volumes::{external_root, is_volume_root, mount_of};
use crate::platform::lowercase;
use crate::scan::trash::move_into_trash;

/// Each drive's own Trash, which holds one folder per user id.
const VOLUME_TRASH: &str = ".Trashes";

const NETWORK_DRIVE: &str =
    "Network drives have no Trash, so this item would be deleted for good. It was left in place.";

/// Folders macOS keeps at the top of a drive.
fn is_drive_system_folder(path: &Path) -> bool {
    let Some(rest) = external_root(path).and_then(|root| path.strip_prefix(root).ok()) else {
        return false;
    };
    rest == Path::new(".trashes")
        || [
            ".spotlight-v100",
            ".fseventsd",
            ".documentrevisions-v100",
            ".temporaryitems",
        ]
        .iter()
        .any(|name| rest.starts_with(name))
}

pub(crate) fn is_protected_path(path: &Path) -> bool {
    // APFS ignores case by default, so `/system` and `~/library` name the protected folders too.
    let path = &lowercase(path);
    if is_volume_root(path) || is_drive_system_folder(path) {
        return true;
    }
    let protected_exact = [
        "/",
        "/System",
        "/Library",
        "/Applications",
        "/Users",
        "/bin",
        "/sbin",
        "/usr",
        "/var",
        "/private",
        "/private/var",
        "/private/etc",
        "/tmp",
        "/private/tmp",
        "/etc",
        "/dev",
        "/Volumes",
        "/cores",
        "/opt",
        "/Users/Shared",
    ];
    for entry in protected_exact {
        if *path == lowercase(Path::new(entry)) {
            return true;
        }
    }
    if is_protected_temp_root(path) {
        return true;
    }
    if path.starts_with("/system") || path.starts_with("/bin") || path.starts_with("/sbin") {
        return true;
    }
    if let Some(home) = home_dir() {
        let home_path = lowercase(&home);
        if *path == home_path {
            return true;
        }
        for top in [
            "Applications",
            "Desktop",
            "Documents",
            "Downloads",
            "Library",
            "Library/Application Support",
            "Library/Containers",
            "Library/Group Containers",
            "Library/Keychains",
            "Library/Mail",
            "Library/Messages",
            "Library/Mobile Documents",
            "Library/Preferences",
            "Pictures",
            "Music",
            "Movies",
            ".Trash",
        ] {
            if *path == home_path.join(top.to_lowercase()) {
                return true;
            }
        }
    }
    false
}

/// Exact temp roots that must never be trashed themselves (children inside them are handled
/// separately). `path` must already be lowercased.
fn is_protected_temp_root(path: &Path) -> bool {
    let matches_exact_or_canonical = |candidate: &Path| {
        *path == lowercase(candidate)
            || dunce::canonicalize(candidate).is_ok_and(|real| *path == lowercase(&real))
    };
    if matches_exact_or_canonical(&std::env::temp_dir()) {
        return true;
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let claude_dir = format!("claude-{uid}");
    if *path == Path::new("/tmp").join(&claude_dir)
        || *path == Path::new("/private/tmp").join(&claude_dir)
    {
        return true;
    }
    if let Some(dir) = std::env::var_os("CLAUDE_CODE_TMPDIR").filter(|value| !value.is_empty())
        && matches_exact_or_canonical(Path::new(&dir))
    {
        return true;
    }
    false
}

/// The Trash folder for `target`: the drive's own for one under `/Volumes`, else the user's.
pub(crate) fn trash_dir_for(target: &Path) -> Result<PathBuf, String> {
    if let Some(root) = external_root(target) {
        let mount = mount_of(&root).map_err(|err| err.to_string())?;
        if !mount.is_local() {
            return Err(NETWORK_DRIVE.to_string());
        }
        // `/Volumes` also links to the boot disk, whose items belong in the user's Trash.
        if external_root(&mount.path).is_some() {
            // SAFETY: getuid has no preconditions and cannot fail.
            let uid = unsafe { libc::getuid() };
            return Ok(mount.path.join(VOLUME_TRASH).join(uid.to_string()));
        }
    }
    home_dir()
        .map(|home| home.join(".Trash"))
        .ok_or_else(|| "Could not determine HOME directory".to_string())
}

/// Trash through Finder, which records where the item came from so "Put Back" works.
/// Falls back to a plain move when Finder cannot do it, e.g. when Automation is not allowed.
pub(crate) fn move_to_trash(target: &Path, trash_dir: &Path) -> Result<(PathBuf, bool), String> {
    // Finder resolves a link to what it points to, so a link is moved itself instead.
    let is_link = fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link {
        match finder_trash(target) {
            Ok(dest) => return Ok((dest, true)),
            // Finder trashed it and only its reply went wrong.
            Err(_) if fs::symlink_metadata(target).is_err() => {
                let name = target.file_name().unwrap_or_default();
                return Ok((trash_dir.join(name), true));
            }
            Err(_) => {}
        }
    }
    prepare_volume_trash(trash_dir)?;
    move_into_trash(target, trash_dir).map(|dest| (dest, false))
}

/// Create a drive's Trash the way Finder does: anyone can add their own folder to it, and nobody
/// can list or open another user's.
fn prepare_volume_trash(trash_dir: &Path) -> Result<(), String> {
    let Some(shared) = trash_dir.parent().filter(|dir| dir.ends_with(VOLUME_TRASH)) else {
        return Ok(());
    };
    let create = || {
        if fs::symlink_metadata(shared).is_err() {
            fs::create_dir(shared)?;
            // Set afterwards, because the umask would drop bits from a mode given at creation.
            fs::set_permissions(shared, Permissions::from_mode(0o1333))?;
        }
        if fs::symlink_metadata(trash_dir).is_err() {
            DirBuilder::new().mode(0o700).create(trash_dir)?;
        }
        Ok(())
    };
    create().map_err(|err: std::io::Error| err.to_string())
}

fn finder_trash(target: &Path) -> Result<PathBuf, String> {
    // The path goes in as an argument, never into the script text.
    let output = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "set target to POSIX file (item 1 of argv) as alias",
            "-e",
            "tell application \"Finder\" to set trashed to (delete target) as alias",
            "-e",
            "return POSIX path of trashed",
            "-e",
            "end run",
        ])
        .arg(target)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let dest = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let dest = dest.strip_suffix('/').unwrap_or(&dest);
    Ok(PathBuf::from(dest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_roots_and_their_system_folders_are_protected() {
        for path in [
            "/Volumes/T7",
            "/volumes/t7",
            "/Volumes/T7/.Trashes",
            "/Volumes/T7/.Spotlight-V100/Store",
            "/Volumes/T7/.fseventsd",
        ] {
            assert!(is_protected_path(Path::new(path)), "{path}");
        }
        for path in ["/Volumes/T7/Movies", "/Volumes/T7/Movies/.fseventsd"] {
            assert!(!is_protected_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn boot_disk_items_go_to_the_users_trash() {
        let trash = home_dir().unwrap().join(".Trash");
        assert_eq!(trash_dir_for(Path::new("/Users/me/a")).unwrap(), trash);
        assert!(trash_dir_for(Path::new("/Volumes/storage-saver-missing/a")).is_err());
    }

    #[test]
    fn a_drives_trash_is_shared_but_each_users_folder_is_private() {
        let base = std::env::temp_dir().join(format!("storage-saver-trash-{}", std::process::id()));
        let trash = base.join(VOLUME_TRASH).join("501");
        fs::create_dir_all(&base).unwrap();
        prepare_volume_trash(&trash).unwrap();
        prepare_volume_trash(&trash).unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&trash), 0o700);
        assert_eq!(mode(trash.parent().unwrap()), 0o1333);
        fs::set_permissions(trash.parent().unwrap(), Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }
}
