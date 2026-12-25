//! Windows path rules. Pure string work, so it runs and is tested on any OS.

use super::FileKey;

const VERBATIM: &str = r"\\?\";

/// The shell takes paths up to `MAX_PATH`, which counts the null at the end, and rejects the
/// `\\?\` form.
const SHELL_LIMIT: usize = 260;

/// Seconds from 1601-01-01, where FILETIME starts, to the Unix epoch.
const FILETIME_UNIX_GAP: i64 = 11_644_473_600;

/// Folders and files that are never offered for the Recycle Bin, as lowercase text.
pub(crate) struct ProtectedEnv {
    pub(crate) system_root: String,
    pub(crate) program_files: String,
    pub(crate) program_files_x86: String,
    pub(crate) program_data: String,
    pub(crate) profile: String,
}

/// Folders of the user profile that are protected themselves, though not what is inside them.
const PROFILE_FOLDERS: &[&str] = &[
    "desktop",
    "documents",
    "downloads",
    "pictures",
    "music",
    "videos",
    "appdata",
    "appdata\\local",
    "appdata\\local\\temp",
    "appdata\\roaming",
    "appdata\\locallow",
    "onedrive",
];

/// Names at a drive root that belong to Windows.
const DRIVE_ROOT_ENTRIES: &[&str] = &[
    "$recycle.bin",
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "bootmgr",
    "bootnxt",
    "users",
    "users\\public",
    "users\\default",
];

/// The plain form of a path: `X:\folder\file`, upper-case drive letter, `\` separators, no
/// trailing `\` except at a drive root. `None` for anything else, such as network paths,
/// drive-relative paths, `..`, alternate data streams, and control characters.
pub(crate) fn normalize(input: &str) -> Option<String> {
    normalize_inner(input.trim())
}

/// Like `normalize`, without trimming leading or trailing whitespace. Used for paths already
/// read from the file system, where a name may end in a space.
pub(crate) fn normalize_exact(input: &str) -> Option<String> {
    normalize_inner(input)
}

fn normalize_inner(input: &str) -> Option<String> {
    if input.chars().any(char::is_control) {
        return None;
    }
    let slashed = input.replace('/', "\\");
    let path = match slashed.strip_prefix(VERBATIM) {
        Some(rest) => {
            if rest
                .get(..4)
                .is_some_and(|head| head.eq_ignore_ascii_case("UNC\\"))
            {
                return None;
            }
            rest
        }
        None => slashed.as_str(),
    };

    let bytes = path.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let tail = &path[2..];
    if !tail.is_empty() && !tail.starts_with('\\') {
        return None;
    }
    if tail.contains(':') {
        return None;
    }
    let mut out = String::with_capacity(path.len());
    out.push(char::from(bytes[0].to_ascii_uppercase()));
    out.push_str(":\\");
    let mut first = true;
    for part in tail.split('\\') {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        if !first {
            out.push('\\');
        }
        out.push_str(part);
        first = false;
    }
    Some(out)
}

/// `path` in the `\\?\` form, which the system calls take without the 260 character limit.
/// Expects a path from `normalize`.
pub(crate) fn verbatim(path: &str) -> String {
    if path.starts_with(VERBATIM) {
        path.to_owned()
    } else {
        format!("{VERBATIM}{path}")
    }
}

/// `path` in a form short enough for the shell, or `None` when there is none. `shorten` gives the
/// 8.3 form of an existing path. Shortening only the parent is tried first, because the Recycle
/// Bin then keeps the item's own name.
pub(crate) fn shell_path(path: &str, shorten: impl Fn(&str) -> Option<String>) -> Option<String> {
    let fits = |path: &String| path.encode_utf16().count() < SHELL_LIMIT;
    let plain = path.to_owned();
    if fits(&plain) {
        return Some(plain);
    }
    let (parent, name) = path.rsplit_once('\\')?;
    shorten(parent)
        .map(|parent| format!("{}\\{name}", parent.trim_end_matches('\\')))
        .filter(fits)
        .or_else(|| shorten(path).filter(fits))
}

pub(crate) fn is_drive_root(path: &str) -> bool {
    normalize_exact(path).is_some_and(|plain| plain.len() == 3)
}

/// The drive letter as a number, `A` being 0.
pub(crate) fn drive_index(path: &str) -> Option<u8> {
    normalize_exact(path).map(|plain| plain.as_bytes()[0] - b'A')
}

/// Folds the volume serial and a 128-bit file id into the key that names a file on any volume.
/// A 64-bit id fills only the low half, so the volume serial stays readable in the key.
pub(crate) fn fold_id(serial: u32, id: [u8; 16]) -> FileKey {
    let id = u128::from_le_bytes(id);
    (u64::from(serial) ^ (id >> 64) as u64, id as u64)
}

/// Seconds since the Unix epoch for a FILETIME (100 ns units since 1601).
pub(crate) fn filetime_to_unix(filetime: i64) -> Option<u64> {
    u64::try_from(filetime / 10_000_000 - FILETIME_UNIX_GAP).ok()
}

fn within(path: &str, base: &str) -> bool {
    !base.is_empty()
        && path
            .strip_prefix(base)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Whether `path` is a temp folder itself, or Claude Code's temp tree: `claude` in one of
/// `temps`, or in `claude_tmpdir`, which is protected too. Everything is lowercase and from
/// `normalize`; an empty string stands for an unset variable.
pub(crate) fn is_temp_root(path: &str, temps: &[String], claude_tmpdir: &str) -> bool {
    temps
        .iter()
        .map(String::as_str)
        .chain([claude_tmpdir])
        .filter(|root| !root.is_empty())
        .any(|root| {
            path == root
                || path
                    .strip_prefix(root.trim_end_matches('\\'))
                    .is_some_and(|rest| rest == "\\claude")
        })
}

/// Whether `path` is one Storage Saver must not move: drive roots, Windows and program
/// folders, the profile and its main folders, and the system files at a drive root.
/// `path` must be lowercase and from `normalize`.
pub(crate) fn is_protected(path: &str, env: &ProtectedEnv) -> bool {
    let Some(rest) = path
        .get(1..3)
        .filter(|head| *head == ":\\")
        .and_then(|_| path.get(3..))
    else {
        return false;
    };
    if rest.is_empty()
        || DRIVE_ROOT_ENTRIES.contains(&rest)
        || within(rest, "system volume information")
        || within(rest, "recovery")
        || within(rest, "boot")
    {
        return true;
    }
    if [&env.system_root, &env.program_files, &env.program_files_x86]
        .into_iter()
        .any(|base| within(path, base))
    {
        return true;
    }
    if !env.program_data.is_empty() && path == env.program_data {
        return true;
    }
    path.strip_prefix(env.profile.as_str())
        .filter(|_| !env.profile.is_empty())
        .is_some_and(|below| {
            below.is_empty()
                || below
                    .strip_prefix('\\')
                    .is_some_and(|folder| PROFILE_FOLDERS.contains(&folder))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_accepts_and_cleans_drive_paths() {
        let cases = [
            ("C:\\", "C:\\"),
            ("c:", "C:\\"),
            ("c:/", "C:\\"),
            ("  d:\\Users\\Me  ", "D:\\Users\\Me"),
            ("c:/windows/system32/", "C:\\windows\\system32"),
            ("C:\\a\\\\b\\.\\c", "C:\\a\\b\\c"),
            ("\\\\?\\C:\\Windows", "C:\\Windows"),
            ("//?/c:/Windows/", "C:\\Windows"),
            ("\\\\?\\C:", "C:\\"),
            (
                "C:\\caf\u{e9}\\\u{6587}\u{4ef6}.txt",
                "C:\\caf\u{e9}\\\u{6587}\u{4ef6}.txt",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize(input).as_deref(), Some(expected), "{input:?}");
        }
    }

    #[test]
    fn normalize_rejects_everything_else() {
        let cases = [
            "",
            "   ",
            "\\\\?\\UNC\\server\\share",
            "\\\\?\\unc\\server\\share\\x",
            "\\\\server\\share\\x",
            "\\\\.\\C:\\x",
            "\\\\?\\Volume{1234}\\x",
            "C:foo",
            "C:foo\\bar",
            "\\foo",
            "/foo",
            "foo\\bar",
            "1:\\x",
            "C:\\a\\..\\b",
            "C:\\..",
            "C:\\a\nb",
            "C:\\a\u{0}b",
            "C:\\a\u{7f}b",
            "C:\\Windows:foo",
            "C:\\file.txt::$DATA",
        ];
        for input in cases {
            assert_eq!(normalize(input), None, "{input:?}");
        }
    }

    #[test]
    fn normalize_exact_preserves_trailing_space() {
        assert_eq!(
            normalize_exact("C:\\dir\\name ").as_deref(),
            Some("C:\\dir\\name ")
        );
        assert_eq!(normalize_exact("  C:\\dir"), None);
        assert!(!is_drive_root("C:\\ "));
    }

    #[test]
    fn verbatim_adds_the_prefix_once() {
        assert_eq!(verbatim("C:\\a\\b"), "\\\\?\\C:\\a\\b");
        assert_eq!(verbatim("\\\\?\\C:\\a"), "\\\\?\\C:\\a");
    }

    #[test]
    fn drive_roots_and_indexes() {
        assert!(is_drive_root("C:\\"));
        assert!(is_drive_root("d:"));
        assert!(is_drive_root("\\\\?\\E:\\"));
        assert!(!is_drive_root("C:\\Windows"));
        assert!(!is_drive_root(""));
        assert!(!is_drive_root("\\\\server\\share"));
        assert_eq!(drive_index("C:\\x"), Some(2));
        assert_eq!(drive_index("a:"), Some(0));
        assert_eq!(drive_index("z:/"), Some(25));
        assert_eq!(drive_index(""), None);
        assert_eq!(drive_index("\\\\server\\share"), None);
    }

    #[test]
    fn file_ids_fold_with_the_volume_serial() {
        let mut id = [0u8; 16];
        id[..8].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(fold_id(7, id), (7, 0x0102_0304_0506_0708));
        id[8..].copy_from_slice(&0x10u64.to_le_bytes());
        assert_eq!(fold_id(7, id), (7 ^ 0x10, 0x0102_0304_0506_0708));
        assert_ne!(fold_id(1, id), fold_id(2, id));
    }

    #[test]
    fn shell_paths_shorten_only_as_much_as_needed() {
        let deep = format!("C:\\{}", "d".repeat(250));
        let path = format!("{deep}\\my file.txt");
        let none = |_: &str| -> Option<String> { None };

        assert_eq!(shell_path("C:\\a.txt", none).as_deref(), Some("C:\\a.txt"));
        assert_eq!(shell_path(&path, none), None);
        // A drive without short names answers with the long path.
        assert_eq!(shell_path(&path, |path| Some(path.to_owned())), None);

        let shorten_parent = |path: &str| (path == deep).then(|| "C:\\DDDDDD~1".to_owned());
        assert_eq!(
            shell_path(&path, shorten_parent).as_deref(),
            Some("C:\\DDDDDD~1\\my file.txt")
        );

        // The name alone is too long to keep, so the whole path is shortened.
        let long_name = format!("C:\\{}\\{}", "d".repeat(100), "n".repeat(255));
        let shorten = |path: &str| {
            Some(if path == long_name {
                "C:\\DDDDDD~1\\NNNNNN~1".to_owned()
            } else {
                "C:\\DDDDDD~1".to_owned()
            })
        };
        assert_eq!(
            shell_path(&long_name, shorten).as_deref(),
            Some("C:\\DDDDDD~1\\NNNNNN~1")
        );
    }

    #[test]
    fn shell_limit_counts_the_null() {
        let path = |length: usize| format!("C:\\{}", "a".repeat(length - 3));
        assert!(shell_path(&path(259), |_| None).is_some());
        assert!(shell_path(&path(260), |_| None).is_none());
    }

    #[test]
    fn filetimes_become_unix_seconds() {
        assert_eq!(filetime_to_unix(116_444_736_000_000_000), Some(0));
        assert_eq!(filetime_to_unix(116_444_736_010_000_000), Some(1));
        assert_eq!(filetime_to_unix(0), None);
    }

    fn env() -> ProtectedEnv {
        ProtectedEnv {
            system_root: "c:\\windows".into(),
            program_files: "c:\\program files".into(),
            program_files_x86: "c:\\program files (x86)".into(),
            program_data: "c:\\programdata".into(),
            profile: "c:\\users\\me".into(),
        }
    }

    #[test]
    fn temp_roots_and_claudes_tree_are_recognised() {
        let temps = ["c:\\users\\me\\temp".to_string(), String::new()];
        let tmpdir = "d:\\scratch";
        for path in [
            "c:\\users\\me\\temp",
            "c:\\users\\me\\temp\\claude",
            "d:\\scratch",
            "d:\\scratch\\claude",
        ] {
            assert!(is_temp_root(path, &temps, tmpdir), "{path}");
        }
        for path in [
            "c:\\users\\me\\temp\\claude\\project",
            "c:\\users\\me\\temp\\x",
            "d:\\scratch\\x",
            "\\claude",
        ] {
            assert!(!is_temp_root(path, &temps, ""), "{path}");
        }
    }

    #[test]
    fn protected_paths() {
        let protected = [
            "c:\\",
            "d:\\",
            "c:\\windows",
            "c:\\windows\\system32",
            "c:\\windows\\system32\\drivers\\etc",
            "c:\\program files",
            "c:\\program files\\app",
            "c:\\program files (x86)",
            "c:\\programdata",
            "c:\\users",
            "d:\\users",
            "c:\\users\\public",
            "c:\\users\\default",
            "c:\\recovery",
            "c:\\recovery\\windowsre\\winre.wim",
            "c:\\boot",
            "c:\\boot\\bcd",
            "c:\\bootmgr",
            "d:\\bootnxt",
            "c:\\users\\me",
            "c:\\users\\me\\desktop",
            "c:\\users\\me\\documents",
            "c:\\users\\me\\downloads",
            "c:\\users\\me\\pictures",
            "c:\\users\\me\\music",
            "c:\\users\\me\\videos",
            "c:\\users\\me\\appdata",
            "c:\\users\\me\\appdata\\local",
            "c:\\users\\me\\appdata\\local\\temp",
            "c:\\users\\me\\appdata\\roaming",
            "c:\\users\\me\\appdata\\locallow",
            "c:\\users\\me\\onedrive",
            "c:\\$recycle.bin",
            "e:\\$recycle.bin",
            "c:\\system volume information",
            "c:\\system volume information\\tracking.log",
            "c:\\pagefile.sys",
            "d:\\hiberfil.sys",
            "c:\\swapfile.sys",
        ];
        for path in protected {
            assert!(is_protected(path, &env()), "{path}");
        }
    }

    #[test]
    fn ordinary_paths_are_not_protected() {
        let ordinary = [
            "c:\\windows2",
            "c:\\program files2",
            "c:\\programdata\\cache",
            "c:\\users\\me\\appdata\\local\\temp\\x",
            "c:\\users\\me\\downloads\\setup.exe",
            "c:\\users\\me2",
            "c:\\users\\other",
            "c:\\users\\public\\documents",
            "c:\\users\\default\\documents",
            "c:\\recovery2",
            "c:\\boot2",
            "d:\\projects\\bootmgr",
            "c:\\data",
            "d:\\windows",
            "d:\\projects\\pagefile.sys",
            "c:\\$recycle.bin\\s-1-5-21\\x",
            "relative",
            "",
        ];
        for path in ordinary {
            assert!(!is_protected(path, &env()), "{path}");
        }
    }

    #[test]
    fn missing_environment_protects_nothing_extra() {
        let empty = ProtectedEnv {
            system_root: String::new(),
            program_files: String::new(),
            program_files_x86: String::new(),
            program_data: String::new(),
            profile: String::new(),
        };
        assert!(is_protected("c:\\", &empty));
        assert!(!is_protected("c:\\windows", &empty));
        assert!(!is_protected("c:\\users\\me\\desktop", &empty));
        assert!(!is_protected("c:\\anything\\else", &empty));
    }
}
