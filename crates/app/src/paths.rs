//! How paths split into volumes and folders on each system.
//!
//! The empty path is the top level that lists volumes instead of folders.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub path: String,
}

impl Crumb {
    fn new(label: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            path: path.into(),
        }
    }
}

impl Os {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Mac
        }
    }

    /// Where the app opens.
    pub fn start_path(self) -> &'static str {
        match self {
            Self::Mac => "/",
            Self::Windows => "",
        }
    }

    /// The volume root that holds `path`.
    pub fn volume_of(self, path: &str) -> String {
        match self {
            Self::Mac => {
                let external = path
                    .strip_prefix("/Volumes/")
                    .and_then(|rest| rest.split('/').next())
                    .filter(|name| !name.is_empty());
                match external {
                    Some(name) => format!("/Volumes/{name}"),
                    None if path.is_empty() => String::new(),
                    None => "/".into(),
                }
            }
            Self::Windows => match path.as_bytes() {
                [letter, b':', ..] if letter.is_ascii_alphabetic() => {
                    format!("{}:\\", letter.to_ascii_uppercase() as char)
                }
                _ => String::new(),
            },
        }
    }

    pub fn is_volume_root(self, path: &str) -> bool {
        !path.is_empty() && path.eq_ignore_ascii_case(&self.volume_of(path))
    }

    /// The folder above `path`. Volumes are listed at the top level, which has none.
    pub fn parent_path(self, path: &str) -> String {
        let path = self.normalized(path);
        if path.is_empty() || self.is_volume_root(&path) {
            return String::new();
        }
        match self {
            Self::Mac => match path.rfind('/') {
                None | Some(0) => "/".into(),
                Some(slash) => path[..slash].into(),
            },
            Self::Windows => match path.rfind('\\') {
                None => String::new(),
                // A drive keeps its separator: `C:` alone means something else.
                Some(slash) if path[..slash].ends_with(':') => path[..=slash].into(),
                Some(slash) => path[..slash].into(),
            },
        }
    }

    /// Whether `path` is `ancestor` or sits somewhere inside it.
    pub fn is_within(self, path: &str, ancestor: &str) -> bool {
        if ancestor.is_empty() {
            return true;
        }
        // External drives are mounted below `/` but are not part of the boot disk.
        if self == Self::Mac && ancestor == "/" {
            return self.volume_of(path) == "/";
        }
        let (path, ancestor) = (self.path_key(path), self.path_key(ancestor));
        let separator = match self {
            Self::Mac => '/',
            Self::Windows => '\\',
        };
        path.strip_prefix(&ancestor).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with(separator) || ancestor.ends_with(separator)
        })
    }

    /// The closest folder above `path` that is left once `trashed` is gone.
    pub fn surviving_parent(self, path: &str, trashed: &str) -> String {
        let mut path = path.to_string();
        while !path.is_empty() && self.is_within(&path, trashed) {
            path = self.parent_path(&path);
        }
        path
    }

    /// Equal for two spellings of the same path.
    pub fn path_key(self, path: &str) -> String {
        match self {
            Self::Mac => path.into(),
            Self::Windows => self.normalized(path).to_lowercase(),
        }
    }

    fn normalized(self, path: &str) -> String {
        match self {
            Self::Mac => path.into(),
            Self::Windows => {
                let path = path.replace('/', "\\");
                let trimmed = path.trim_end_matches('\\');
                if trimmed.len() == 2 && trimmed.ends_with(':') && path.len() > 2 {
                    format!("{trimmed}\\")
                } else {
                    trimmed.into()
                }
            }
        }
    }

    /// Accessible name of the capacity bar for `volume`.
    pub fn disk_label(self, volume: &str) -> String {
        match (self, volume) {
            (Self::Mac, "") => "This Mac disk usage".into(),
            (Self::Mac, "/") => "Boot disk usage".into(),
            (Self::Windows, "") => "This PC disk usage".into(),
            _ => format!(
                "Disk usage of {}",
                volume
                    .trim_start_matches("/Volumes/")
                    .trim_end_matches('\\')
            ),
        }
    }

    /// What Largest Files scans while `path` is being viewed. macOS asks before an app reads an
    /// external drive, which can also be slow, so it scans only the drive in view.
    pub fn largest_root(self, path: &str) -> String {
        match self {
            Self::Mac => self.volume_of(path),
            Self::Windows => String::new(),
        }
    }

    /// What a scan of `root` covers, as in "Scanning this Mac".
    pub fn scan_target(self, root: &str) -> &str {
        match (self, root) {
            (Self::Mac, "" | "/") => "this Mac",
            (Self::Mac, _) => root.trim_start_matches("/Volumes/"),
            (Self::Windows, _) => "this PC",
        }
    }

    pub fn file_manager(self) -> &'static str {
        match self {
            Self::Mac => "Finder",
            Self::Windows => "File Explorer",
        }
    }

    pub fn enter_key(self) -> &'static str {
        match self {
            Self::Mac => "Return",
            Self::Windows => "Enter",
        }
    }

    pub fn settings_shortcut(self) -> &'static str {
        match self {
            Self::Mac => "⌘,",
            Self::Windows => "Ctrl+,",
        }
    }

    /// The top level, then the volume, then each folder down to `path`.
    pub fn breadcrumbs(self, path: &str) -> Vec<Crumb> {
        match self {
            Self::Mac => {
                let mut crumbs = vec![Crumb::new("This Mac", "")];
                if path.is_empty() {
                    return crumbs;
                }
                let volume = self.volume_of(path);
                let (label, mut current) = match volume.strip_prefix("/Volumes/") {
                    Some(name) => (name.to_string(), volume.clone()),
                    None => ("Boot Disk".to_string(), String::new()),
                };
                crumbs.push(Crumb::new(label, volume.as_str()));
                for part in path[volume.len()..].split('/').filter(|p| !p.is_empty()) {
                    current = format!("{current}/{part}");
                    crumbs.push(Crumb::new(part, current.as_str()));
                }
                crumbs
            }
            Self::Windows => {
                let mut crumbs = vec![Crumb::new("This PC", "")];
                let mut current = String::new();
                for part in path.split('\\').filter(|p| !p.is_empty()) {
                    current = if current.is_empty() {
                        format!("{part}\\")
                    } else {
                        format!("{}\\{part}", current.trim_end_matches('\\'))
                    };
                    crumbs.push(Crumb::new(part, current.as_str()));
                }
                crumbs
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trail(os: Os, path: &str) -> Vec<(String, String)> {
        os.breadcrumbs(path)
            .into_iter()
            .map(|crumb| (crumb.label, crumb.path))
            .collect()
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(label, path)| (label.to_string(), path.to_string()))
            .collect()
    }

    #[test]
    fn mac_breadcrumbs_name_the_volume() {
        assert_eq!(trail(Os::Mac, ""), pairs(&[("This Mac", "")]));
        assert_eq!(
            trail(Os::Mac, "/Users/me"),
            pairs(&[
                ("This Mac", ""),
                ("Boot Disk", "/"),
                ("Users", "/Users"),
                ("me", "/Users/me"),
            ])
        );
        assert_eq!(
            trail(Os::Mac, "/Volumes/T7/Photos"),
            pairs(&[
                ("This Mac", ""),
                ("T7", "/Volumes/T7"),
                ("Photos", "/Volumes/T7/Photos"),
            ])
        );
    }

    #[test]
    fn windows_breadcrumbs_start_at_the_drive() {
        assert_eq!(
            trail(Os::Windows, "C:\\Users\\me"),
            pairs(&[
                ("This PC", ""),
                ("C:", "C:\\"),
                ("Users", "C:\\Users"),
                ("me", "C:\\Users\\me"),
            ])
        );
    }

    #[test]
    fn volume_roots_are_told_apart_from_folders() {
        for (os, path, expected) in [
            (Os::Mac, "", false),
            (Os::Mac, "/", true),
            (Os::Mac, "/Users", false),
            (Os::Mac, "/Volumes", false),
            (Os::Mac, "/Volumes/T7", true),
            (Os::Mac, "/Volumes/T7/a", false),
            (Os::Windows, "", false),
            (Os::Windows, "C:\\", true),
            (Os::Windows, "d:\\", true),
            (Os::Windows, "C:\\Users", false),
        ] {
            assert_eq!(os.is_volume_root(path), expected, "{os:?} {path:?}");
        }
    }

    #[test]
    fn parents_stop_at_the_volume() {
        for (os, path, parent) in [
            (Os::Mac, "/Users/me", "/Users"),
            (Os::Mac, "/Users", "/"),
            (Os::Mac, "/", ""),
            (Os::Mac, "/Volumes/T7", ""),
            (Os::Mac, "/Volumes/T7/a", "/Volumes/T7"),
            (Os::Mac, "", ""),
            (Os::Windows, "C:\\Users\\me", "C:\\Users"),
            (Os::Windows, "C:\\Users\\", "C:\\"),
            (Os::Windows, "C:\\", ""),
            (Os::Windows, "", ""),
        ] {
            assert_eq!(os.parent_path(path), parent, "{os:?} {path:?}");
        }
    }

    #[test]
    fn a_path_is_within_itself_and_what_holds_it() {
        for (os, path, ancestor, expected) in [
            (Os::Mac, "/a/b", "/a", true),
            (Os::Mac, "/a", "/a", true),
            (Os::Mac, "/ab", "/a", false),
            (Os::Mac, "/a", "/", true),
            (Os::Mac, "/A/b", "/a", false),
            (Os::Mac, "/Volumes/T7/a", "/", false),
            (Os::Mac, "/Volumes/T70/a", "/Volumes/T7", false),
            (Os::Mac, "/Volumes/T7", "", true),
            (Os::Mac, "", "/", false),
            (Os::Windows, "c:/users/ME", "C:\\Users", true),
            (Os::Windows, "C:\\Users", "c:\\", true),
            (Os::Windows, "C:\\Users2", "C:\\Users", false),
            (Os::Windows, "D:\\a", "C:\\", false),
        ] {
            assert_eq!(
                os.is_within(path, ancestor),
                expected,
                "{path:?} in {ancestor:?}"
            );
        }
    }

    #[test]
    fn leaving_a_trashed_folder_keeps_the_spelling_of_the_path() {
        assert_eq!(
            Os::Mac.surviving_parent("/Users/me/sub", "/Users/me"),
            "/Users"
        );
        assert_eq!(Os::Mac.surviving_parent("/", "/"), "");
        assert_eq!(Os::Mac.surviving_parent("", ""), "");
        assert_eq!(
            Os::Windows.surviving_parent("C:\\Users\\Me\\Sub", "c:\\users\\me"),
            "C:\\Users"
        );
    }

    #[test]
    fn disks_are_named() {
        assert_eq!(Os::Mac.disk_label("/"), "Boot disk usage");
        assert_eq!(
            Os::Mac.disk_label("/Volumes/My Drive"),
            "Disk usage of My Drive"
        );
        assert_eq!(Os::Windows.disk_label("C:\\"), "Disk usage of C:");
    }

    #[test]
    fn largest_files_covers_the_drive_in_view_or_the_whole_pc() {
        for (os, path, root, target) in [
            (Os::Mac, "", "", "this Mac"),
            (Os::Mac, "/Users/me", "/", "this Mac"),
            (
                Os::Mac,
                "/Volumes/My Drive/a",
                "/Volumes/My Drive",
                "My Drive",
            ),
            (Os::Windows, "", "", "this PC"),
            (Os::Windows, "D:\\Games", "", "this PC"),
        ] {
            assert_eq!(os.largest_root(path), root, "{os:?} {path:?}");
            assert_eq!(os.scan_target(root), target, "{os:?} {root:?}");
        }
    }
}
