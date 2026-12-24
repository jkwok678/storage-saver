//! The boot disk, drives mounted under `/Volumes`, and their capacity.

use std::collections::HashSet;
use std::ffi::{CStr, CString, OsStr};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crate::platform::Volume;
use crate::scan::DiskSummary;

const BOOT: &str = "/";

/// One mounted file system, as `statfs` describes it.
pub(super) struct Mount {
    pub(super) path: PathBuf,
    /// The device, such as `/dev/disk4s1`.
    source: String,
    kind: String,
    flags: u32,
    total: u64,
    available: u64,
}

impl Mount {
    fn new(stat: &libc::statfs) -> Self {
        // SAFETY: the kernel null-terminates each of these fixed-size names.
        let (path, source, kind) = unsafe {
            (
                CStr::from_ptr(stat.f_mntonname.as_ptr()),
                CStr::from_ptr(stat.f_mntfromname.as_ptr()),
                CStr::from_ptr(stat.f_fstypename.as_ptr()),
            )
        };
        let block = u64::from(stat.f_bsize);
        Self {
            path: PathBuf::from(OsStr::from_bytes(path.to_bytes())),
            source: source.to_string_lossy().into_owned(),
            kind: kind.to_string_lossy().into_owned(),
            flags: stat.f_flags,
            total: stat.f_blocks.saturating_mul(block),
            available: stat.f_bavail.saturating_mul(block),
        }
    }

    pub(super) fn is_local(&self) -> bool {
        self.flags & libc::MNT_LOCAL as u32 != 0
    }

    /// A drive Finder would show, rather than a network share or one of the system's own mounts.
    fn is_external_drive(&self) -> bool {
        self.is_local()
            && self.flags & libc::MNT_DONTBROWSE as u32 == 0
            && external_root(&self.path).is_some_and(|root| root == self.path)
    }

    /// What the free space belongs to. APFS volumes in one container share theirs.
    fn space_key(&self) -> &str {
        if self.kind == "apfs" {
            apfs_container(&self.source)
        } else {
            &self.source
        }
    }
}

/// `/dev/disk4` for `/dev/disk4s1s1`.
fn apfs_container(source: &str) -> &str {
    let Some(rest) = source.strip_prefix("/dev/disk") else {
        return source;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    &source[..source.len() - rest.len() + digits]
}

/// The mount that holds `path`.
pub(super) fn mount_of(path: &Path) -> io::Result<Mount> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path is a valid C string, and stat is only read once statfs has filled it.
    unsafe {
        if libc::statfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Mount::new(&stat.assume_init()))
    }
}

/// Every mounted file system. Does not touch the drives, so a sleeping one is not woken.
fn mounts() -> Vec<Mount> {
    // SAFETY: a null buffer asks only for the count.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    // Room for a few more, in case a drive is mounted between the two calls.
    let room = usize::try_from(count).unwrap_or(0) + 8;
    let mut stats: Vec<libc::statfs> = Vec::with_capacity(room);
    let size = room * size_of::<libc::statfs>();
    // SAFETY: the buffer has room for `size` bytes, and the call returns how many entries it filled.
    unsafe {
        let filled = libc::getfsstat(stats.as_mut_ptr(), size as libc::c_int, libc::MNT_NOWAIT);
        stats.set_len(usize::try_from(filled).unwrap_or(0).min(room));
    }
    stats.iter().map(Mount::new).collect()
}

/// The boot disk, then every external drive by name.
fn drives() -> Vec<io::Result<Mount>> {
    let mut external: Vec<Mount> = mounts()
        .into_iter()
        .filter(Mount::is_external_drive)
        .collect();
    external.sort_by_cached_key(|mount| mount.path.to_string_lossy().to_lowercase());
    std::iter::once(mount_of(Path::new(BOOT)))
        .chain(external.into_iter().map(Ok))
        .collect()
}

/// `/Volumes/Name` for a path on, or at, a drive mounted there.
pub(super) fn external_root(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let (Some(Component::RootDir), Some(Component::Normal(top)), Some(Component::Normal(name))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    top.eq_ignore_ascii_case("Volumes")
        .then(|| Path::new("/").join(top).join(name))
}

pub(crate) fn is_volume_root(path: &Path) -> bool {
    path == Path::new(BOOT) || external_root(path).is_some_and(|root| root == path)
}

/// Stored trees are kept per volume: 0 for the boot disk, and one picked by name for the others.
/// Two drives that land on the same slot only replace each other's tree.
pub(crate) fn volume_slot(path: &Path) -> usize {
    external_root(path).map_or(0, |root| {
        let mut hasher = DefaultHasher::new();
        root.to_string_lossy().to_lowercase().hash(&mut hasher);
        1 + (hasher.finish() % 26) as usize
    })
}

pub(crate) fn volumes() -> Vec<Volume> {
    drives()
        .into_iter()
        .map(|drive| match drive {
            Ok(mount) => Volume {
                label: match mount.path.file_name() {
                    Some(name) => name.to_string_lossy().into_owned(),
                    None => "Boot Disk".to_string(),
                },
                path: mount.path,
                total: mount.total,
                available: mount.available,
                error: None,
            },
            Err(err) => Volume {
                path: PathBuf::from(BOOT),
                label: "Boot Disk".to_string(),
                total: 0,
                available: 0,
                error: Some(err.to_string()),
            },
        })
        .collect()
}

/// Adds up the drives, counting space that APFS volumes share once.
fn combined(mounts: &[Mount]) -> DiskSummary {
    let mut seen = HashSet::new();
    let (mut total, mut available) = (0u64, 0u64);
    for mount in mounts {
        if seen.insert(mount.space_key()) {
            total = total.saturating_add(mount.total);
            available = available.saturating_add(mount.available);
        }
    }
    summary(total, available)
}

fn summary(total: u64, available: u64) -> DiskSummary {
    DiskSummary {
        total,
        available,
        used: total.saturating_sub(available),
    }
}

/// The volume holding `path`, or every drive together for no path or the top level.
pub(crate) fn volume_summary(path: Option<&Path>) -> Result<DiskSummary, String> {
    let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) else {
        let mounts: Vec<Mount> = drives().into_iter().flatten().collect();
        return Ok(combined(&mounts));
    };
    let root = external_root(path).unwrap_or_else(|| PathBuf::from(BOOT));
    let mount = mount_of(&root).map_err(|err| err.to_string())?;
    Ok(summary(mount.total, mount.available))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: u32 = libc::MNT_LOCAL as u32;
    const HIDDEN: u32 = libc::MNT_DONTBROWSE as u32;

    fn mount(path: &str, source: &str, kind: &str, flags: u32) -> Mount {
        Mount {
            path: path.into(),
            source: source.into(),
            kind: kind.into(),
            flags,
            total: 100,
            available: 40,
        }
    }

    #[test]
    fn only_browsable_local_mounts_under_volumes_are_external_drives() {
        let cases = [
            ("/Volumes/T7", LOCAL, true),
            ("/Volumes/My Drive", LOCAL, true),
            ("/Volumes/Recovery", LOCAL | HIDDEN, false),
            ("/Volumes/share", 0, false),
            ("/Volumes/T7/nested", LOCAL, false),
            ("/System/Volumes/Data", LOCAL, false),
            ("/", LOCAL, false),
        ];
        for (path, flags, expected) in cases {
            let mount = mount(path, "/dev/disk9s1", "apfs", flags);
            assert_eq!(mount.is_external_drive(), expected, "{path}");
        }
    }

    #[test]
    fn space_shared_in_an_apfs_container_counts_once() {
        let summary = combined(&[
            mount("/", "/dev/disk3s1s1", "apfs", LOCAL),
            mount("/Volumes/Work", "/dev/disk3s7", "apfs", LOCAL),
            mount("/Volumes/T7", "/dev/disk30s1", "apfs", LOCAL),
            mount("/Volumes/A", "/dev/disk5s1", "exfat", LOCAL),
            mount("/Volumes/B", "/dev/disk5s2", "exfat", LOCAL),
        ]);
        assert_eq!(
            (summary.total, summary.available, summary.used),
            (400, 160, 240)
        );
    }

    #[test]
    fn mount_list_holds_the_boot_disk() {
        assert!(mounts().iter().any(|mount| mount.path == Path::new(BOOT)));
    }

    #[test]
    fn drive_paths_map_to_roots_and_slots() {
        let root = |path: &str| external_root(Path::new(path));
        assert_eq!(root("/Volumes/T7/a/b"), Some("/Volumes/T7".into()));
        assert_eq!(root("/Volumes/T7"), Some("/Volumes/T7".into()));
        assert_eq!(root("/Volumes"), None);
        assert_eq!(root("/VolumesExtra/T7"), None);

        assert!(is_volume_root(Path::new("/")));
        assert!(is_volume_root(Path::new("/Volumes/T7")));
        assert!(!is_volume_root(Path::new("/Volumes")));
        assert!(!is_volume_root(Path::new("/Volumes/T7/a")));

        assert_eq!(volume_slot(Path::new("/Users/me")), 0);
        let slot = volume_slot(Path::new("/Volumes/T7"));
        assert!((1..27).contains(&slot));
        assert_eq!(volume_slot(Path::new("/Volumes/T7/a/b")), slot);
    }
}
