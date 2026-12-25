//! Honest reclaimable space measurement that accounts for APFS clones and hardlinks.

use std::fs;
use std::path::Path;

use super::types::ReclaimableSize;

/// Measure `(allocated_bytes, reclaimable)` for `path` without following symlinks.
///
/// Returns `None` if `cancelled()` fires or `path` cannot be inspected.
pub fn measure_reclaimable(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Option<(u64, ReclaimableSize)> {
    if cancelled() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    let file_type = meta.file_type();
    if file_type.is_symlink() || !(file_type.is_file() || file_type.is_dir()) {
        return Some((0, ReclaimableSize::AtLeast(0)));
    }
    measure_impl(path, &meta, file_type.is_file(), cancelled)
}

#[cfg(target_os = "macos")]
fn measure_impl(
    path: &Path,
    meta: &fs::Metadata,
    is_file: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<(u64, ReclaimableSize)> {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::collections::hash_map::Entry;
    use std::ffi::{CString, OsStr};
    use std::io::{self, ErrorKind};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    use crate::platform;

    // Values verified against macOS <sys/attr.h> and <sys/vnode.h>.
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
    const FSOPT_NOFOLLOW: u64 = 0x0000_0001;
    const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x0000_0020;
    const VREG: u32 = 1;
    const VDIR: u32 = 2;

    const BULK_COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
        | libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_DEVID
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_FILEID
        | ATTR_CMN_ERROR;
    const BULK_FILE: u32 = libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE;

    thread_local! {
        /// Reused across directory reads. `u64` keeps it 8-byte aligned.
        static RECLAIM_BUFFER: RefCell<Vec<u64>> = RefCell::new(vec![0; 64 * 1024 / 8]);
    }

    fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    }

    fn read_i64(bytes: &[u8], at: usize) -> Option<i64> {
        Some(i64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    }

    fn single_file_reclaimable(path: &Path, meta: &fs::Metadata) -> (u64, ReclaimableSize) {
        let fallback = || {
            let alloc = platform::allocated_bytes(path, meta);
            (alloc, ReclaimableSize::UpTo(alloc))
        };
        let Ok(cpath) = CString::new(path.as_os_str().as_bytes()) else {
            return fallback();
        };
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_RETURNED_ATTRS,
            volattr: 0,
            dirattr: 0,
            fileattr: BULK_FILE,
            forkattr: ATTR_CMNEXT_PRIVATESIZE,
        };
        let mut buffer = [0u64; 16];
        let size = std::mem::size_of_val(&buffer);
        // SAFETY: `cpath` is a valid NUL-terminated string, `request` and `buffer` outlive the
        // call, and `size` matches `buffer`'s byte length.
        let rc = unsafe {
            libc::getattrlist(
                cpath.as_ptr(),
                (&raw mut request).cast(),
                buffer.as_mut_ptr().cast(),
                size,
                (FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED) as libc::c_uint,
            )
        };
        if rc != 0 {
            return fallback();
        }
        // SAFETY: `buffer` is initialized memory and `u8` has no alignment requirements.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
        let Some(length) = read_u32(bytes, 0).map(|n| n as usize) else {
            return fallback();
        };
        let Some(entry) = bytes.get(..length) else {
            return fallback();
        };
        let mut at = 4;
        let take_u32 = |at: &mut usize| {
            let value = read_u32(entry, *at);
            *at += 4;
            value
        };
        let Some(_common) = take_u32(&mut at) else {
            return fallback();
        };
        let Some(_vol) = take_u32(&mut at) else {
            return fallback();
        };
        let Some(_dir) = take_u32(&mut at) else {
            return fallback();
        };
        let Some(file) = take_u32(&mut at) else {
            return fallback();
        };
        let Some(fork) = take_u32(&mut at) else {
            return fallback();
        };
        let links = if file & libc::ATTR_FILE_LINKCOUNT != 0 {
            let Some(v) = take_u32(&mut at) else {
                return fallback();
            };
            v
        } else {
            1
        };
        let alloc = if file & libc::ATTR_FILE_ALLOCSIZE != 0 {
            let Some(v) = read_u64(entry, at) else {
                return fallback();
            };
            at += 8;
            v
        } else {
            return fallback();
        };
        let has_priv = fork & ATTR_CMNEXT_PRIVATESIZE != 0;
        let priv_bytes = if has_priv {
            let Some(raw) = read_i64(entry, at) else {
                return fallback();
            };
            u64::try_from(raw).unwrap_or(0).min(alloc)
        } else {
            alloc
        };
        if links > 1 {
            (
                alloc,
                if has_priv {
                    ReclaimableSize::AtLeast(0)
                } else {
                    ReclaimableSize::UpTo(0)
                },
            )
        } else {
            (
                alloc,
                if has_priv {
                    ReclaimableSize::AtLeast(priv_bytes)
                } else {
                    ReclaimableSize::UpTo(alloc)
                },
            )
        }
    }

    enum RawBulkEntry<'a> {
        Dir(&'a OsStr),
        File {
            dev: u32,
            file_id: u64,
            has_id: bool,
            links: u32,
            alloc: u64,
            priv_bytes: Option<u64>,
        },
    }

    fn parse_entry(entry: &[u8]) -> Option<RawBulkEntry<'_>> {
        let mut at = 4;
        let take_u32 = |at: &mut usize| {
            let value = read_u32(entry, *at);
            *at += 4;
            value
        };
        let common = take_u32(&mut at)?;
        let _vol = take_u32(&mut at)?;
        let _dir = take_u32(&mut at)?;
        let file = take_u32(&mut at)?;
        let fork = take_u32(&mut at)?;

        let mut name: &[u8] = &[];
        if common & libc::ATTR_CMN_NAME != 0 {
            let reference = at;
            let offset = read_u32(entry, at)? as i32;
            let length = read_u32(entry, at + 4)? as usize;
            at += 8;
            let start = reference.checked_add_signed(offset as isize)?;
            name = entry.get(start..start.checked_add(length)?)?;
            name = name.strip_suffix(&[0]).unwrap_or(name);
        }
        let has_dev = common & libc::ATTR_CMN_DEVID != 0;
        let dev = if has_dev { take_u32(&mut at)? } else { 0 };
        let kind = if common & libc::ATTR_CMN_OBJTYPE != 0 {
            take_u32(&mut at)?
        } else {
            0
        };
        let has_file_id = common & libc::ATTR_CMN_FILEID != 0;
        let file_id = if has_file_id {
            let value = read_u64(entry, at)?;
            at += 8;
            value
        } else {
            0
        };
        if common & ATTR_CMN_ERROR != 0 {
            let errno = take_u32(&mut at)?;
            if errno != 0 {
                return None;
            }
        }

        match kind {
            VDIR => Some(RawBulkEntry::Dir(OsStr::from_bytes(name))),
            VREG => {
                let links = if file & libc::ATTR_FILE_LINKCOUNT != 0 {
                    take_u32(&mut at)?
                } else {
                    1
                };
                let alloc = if file & libc::ATTR_FILE_ALLOCSIZE != 0 {
                    let value = read_u64(entry, at)?;
                    at += 8;
                    value
                } else {
                    0
                };
                let priv_bytes = if fork & ATTR_CMNEXT_PRIVATESIZE != 0 {
                    let raw = read_i64(entry, at)?;
                    Some(u64::try_from(raw).unwrap_or(0).min(alloc))
                } else {
                    None
                };
                Some(RawBulkEntry::File {
                    dev,
                    file_id,
                    has_id: has_dev && has_file_id,
                    links,
                    alloc,
                    priv_bytes,
                })
            }
            _ => None,
        }
    }

    fn read_dir_reclaimable(
        dir: &Path,
        use_extended: bool,
        mut each: impl FnMut(RawBulkEntry<'_>),
    ) -> io::Result<()> {
        let cpath = CString::new(dir.as_os_str().as_bytes())
            .map_err(|err| io::Error::new(ErrorKind::InvalidInput, err))?;
        // SAFETY: `cpath` is a valid NUL-terminated string.
        let fd = unsafe {
            libc::open(
                cpath.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just opened and nothing else owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };

        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: BULK_COMMON,
            volattr: 0,
            dirattr: 0,
            fileattr: BULK_FILE,
            forkattr: if use_extended {
                ATTR_CMNEXT_PRIVATESIZE
            } else {
                0
            },
        };
        let options = if use_extended {
            FSOPT_ATTR_CMN_EXTENDED
        } else {
            0
        };

        RECLAIM_BUFFER.with_borrow_mut(|buffer| {
            let size = buffer.len() * 8;
            loop {
                // SAFETY: `request` and `buffer` outlive the call, and `size` is the buffer's
                // length in bytes.
                let count = unsafe {
                    libc::getattrlistbulk(
                        fd.as_raw_fd(),
                        (&raw mut request).cast(),
                        buffer.as_mut_ptr().cast(),
                        size,
                        options,
                    )
                };
                if count < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                if count == 0 {
                    return Ok(());
                }
                // SAFETY: the buffer is `size` initialized bytes, and `u8` has no alignment needs.
                let bytes =
                    unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), size) };
                let mut offset = 0;
                for _ in 0..count {
                    let length = read_u32(bytes, offset).unwrap_or(0) as usize;
                    let Some(end) = offset.checked_add(length) else {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "getattrlistbulk returned a malformed entry",
                        ));
                    };
                    let Some(entry) = bytes.get(offset..end).filter(|_| length > 0) else {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "getattrlistbulk returned a malformed entry",
                        ));
                    };
                    if let Some(parsed) = parse_entry(entry) {
                        each(parsed);
                    }
                    offset = end;
                }
            }
        })
    }

    if is_file {
        return Some(single_file_reclaimable(path, meta));
    }

    let mut stack = vec![path.to_path_buf()];
    let mut total_alloc: u64 = 0;
    let mut total_reclaim: u64 = 0;
    let mut priv_supported = true;
    // (dev, file_id) -> (expected_links, seen_count, alloc, priv_bytes)
    let mut hardlinks: HashMap<(u64, u64), (u32, u32, u64, u64)> = HashMap::new();

    while let Some(dir) = stack.pop() {
        if cancelled() {
            return None;
        }
        let use_extended = priv_supported;
        let result = read_dir_reclaimable(&dir, use_extended, |entry| match entry {
            RawBulkEntry::Dir(name) => {
                if name == OsStr::new(".") || name == OsStr::new("..") {
                    return;
                }
                let child = dir.join(name);
                if !platform::is_excluded(&child) {
                    stack.push(child);
                }
            }
            RawBulkEntry::File {
                dev,
                file_id,
                has_id,
                links,
                alloc,
                priv_bytes,
            } => {
                let priv_bytes = match priv_bytes {
                    Some(p) => p,
                    None => {
                        priv_supported = false;
                        alloc
                    }
                };
                if links <= 1 {
                    total_alloc = total_alloc.saturating_add(alloc);
                    total_reclaim = total_reclaim.saturating_add(priv_bytes);
                } else if has_id {
                    match hardlinks.entry((u64::from(dev), file_id)) {
                        Entry::Vacant(slot) => {
                            total_alloc = total_alloc.saturating_add(alloc);
                            slot.insert((links, 1, alloc, priv_bytes));
                        }
                        Entry::Occupied(mut slot) => {
                            slot.get_mut().1 = slot.get().1.saturating_add(1);
                        }
                    }
                } else {
                    // Without a file id we cannot prove all hardlinks are inside this tree.
                    total_alloc = total_alloc.saturating_add(alloc);
                }
            }
        });

        if let Err(err) = result
            && use_extended
            && matches!(
                err.raw_os_error(),
                Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP)
            )
        {
            priv_supported = false;
            let _ = read_dir_reclaimable(&dir, false, |entry| match entry {
                RawBulkEntry::Dir(name) => {
                    if name == OsStr::new(".") || name == OsStr::new("..") {
                        return;
                    }
                    let child = dir.join(name);
                    if !platform::is_excluded(&child) {
                        stack.push(child);
                    }
                }
                RawBulkEntry::File {
                    dev,
                    file_id,
                    has_id,
                    links,
                    alloc,
                    ..
                } => {
                    if links <= 1 {
                        total_alloc = total_alloc.saturating_add(alloc);
                        total_reclaim = total_reclaim.saturating_add(alloc);
                    } else if has_id {
                        match hardlinks.entry((u64::from(dev), file_id)) {
                            Entry::Vacant(slot) => {
                                total_alloc = total_alloc.saturating_add(alloc);
                                slot.insert((links, 1, alloc, alloc));
                            }
                            Entry::Occupied(mut slot) => {
                                slot.get_mut().1 = slot.get().1.saturating_add(1);
                            }
                        }
                    } else {
                        total_alloc = total_alloc.saturating_add(alloc);
                    }
                }
            });
        }
    }

    for &(_expected_links, seen_count, _alloc, priv_bytes) in hardlinks.values() {
        if seen_count >= _expected_links {
            total_reclaim = total_reclaim.saturating_add(priv_bytes);
        }
    }

    Some((
        total_alloc,
        if priv_supported {
            ReclaimableSize::AtLeast(total_reclaim)
        } else {
            ReclaimableSize::UpTo(total_reclaim)
        },
    ))
}

#[cfg(windows)]
fn measure_impl(
    path: &Path,
    meta: &fs::Metadata,
    is_file: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<(u64, ReclaimableSize)> {
    use std::collections::HashSet;

    use crate::platform::{self, BulkEntry, FileKey};

    if is_file {
        let alloc = platform::allocated_bytes(path, meta);
        return Some((alloc, ReclaimableSize::UpTo(alloc)));
    }

    let mut stack = vec![path.to_path_buf()];
    let mut seen: HashSet<FileKey> = HashSet::new();
    let mut total_alloc: u64 = 0;

    while let Some(dir) = stack.pop() {
        if cancelled() {
            return None;
        }
        let _ = platform::read_dir_bulk(&dir, |entry| match entry {
            BulkEntry::Folder(name) => {
                if name == "." || name == ".." {
                    return;
                }
                let child = dir.join(name);
                if !platform::is_excluded(&child) {
                    stack.push(child);
                }
            }
            BulkEntry::File { bytes, key, .. } => {
                if let Some(key) = key
                    && !seen.insert(key)
                {
                    return;
                }
                total_alloc = total_alloc.saturating_add(bytes);
            }
            BulkEntry::Other | BulkEntry::Error(_) => {}
        });
    }

    Some((total_alloc, ReclaimableSize::UpTo(total_alloc)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_cancelled_return_none() {
        let missing = Path::new("/this/path/should/not/exist/storage-saver-sizing");
        assert_eq!(measure_reclaimable(missing, &|| false), None);
        assert_eq!(measure_reclaimable(missing, &|| true), None);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_returns_zero_without_following() {
        use std::os::unix::fs::symlink;

        let dir =
            std::env::temp_dir().join(format!("storage-saver-sizing-sym-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target.bin");
        fs::write(&target, vec![1u8; 64 * 1024]).unwrap();
        let link = dir.join("link.bin");
        symlink(&target, &link).unwrap();

        assert_eq!(
            measure_reclaimable(&link, &|| false),
            Some((0, ReclaimableSize::AtLeast(0)))
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn measures_hardlinks_and_clones_honestly() {
        let dir =
            std::env::temp_dir().join(format!("storage-saver-sizing-hl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let inside = dir.join("inside");
        fs::create_dir_all(&inside).unwrap();

        // Unique file: allocated and reclaimable should match.
        let unique = inside.join("unique.bin");
        fs::write(&unique, vec![7u8; 64 * 1024]).unwrap();
        let (alloc, rec) = measure_reclaimable(&unique, &|| false).unwrap();
        assert!(alloc >= 64 * 1024);
        assert!(matches!(rec, ReclaimableSize::AtLeast(n) if n >= 64 * 1024));

        // Hardlink entirely inside `inside`: counted once in alloc and once in reclaim.
        let hl_a = inside.join("hl_a.bin");
        let hl_b = inside.join("hl_b.bin");
        fs::write(&hl_a, vec![3u8; 64 * 1024]).unwrap();
        fs::hard_link(&hl_a, &hl_b).unwrap();

        // Hardlink escaping `inside`: counted in alloc, NOT in reclaim.
        let ext_a = inside.join("ext_a.bin");
        let ext_b = dir.join("ext_b.bin");
        fs::write(&ext_a, vec![5u8; 64 * 1024]).unwrap();
        fs::hard_link(&ext_a, &ext_b).unwrap();

        let (dir_alloc, dir_rec) = measure_reclaimable(&inside, &|| false).unwrap();
        let single_alloc = measure_reclaimable(&unique, &|| false).unwrap().0;
        assert!(dir_alloc >= single_alloc * 3);
        let rec_bytes = dir_rec.conservative_bytes().unwrap();
        // `unique` + `hl_{a,b}` are reclaimable, `ext_a` is not.
        assert!(rec_bytes >= single_alloc * 2);
        assert!(rec_bytes < dir_alloc);

        // Single hardlinked file reports 0 reclaimable.
        let (_ea, ext_rec) = measure_reclaimable(&ext_a, &|| false).unwrap();
        assert_eq!(ext_rec.conservative_bytes(), Some(0));

        let _ = fs::remove_dir_all(&dir);
    }
}
