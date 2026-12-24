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
}
