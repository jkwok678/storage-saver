//! Everything that differs between operating systems. Shared code calls through here.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(any(windows, test))]
pub(crate) mod winpath;

#[cfg(not(any(target_os = "macos", windows)))]
compile_error!("Storage Saver supports macOS and Windows only.");

/// The path that lists every volume instead of a folder.
pub(crate) const VIRTUAL_ROOT: &str = "";

/// Identifies a file that other names may link to: volume and file id.
pub(crate) type FileKey = (u64, u64);

/// One entry from a bulk directory read.
pub(crate) enum BulkEntry {
    File {
        name: String,
        bytes: u64,
        /// Set only for files that can be linked from elsewhere, so they count once.
        key: Option<FileKey>,
    },
    Folder(String),
    /// Links, sockets and the like. They take no space of their own worth counting.
    Other,
    /// Only macOS reports an error per entry. Windows reports it for the whole folder.
    #[cfg_attr(windows, allow(dead_code))]
    Error(i32),
}

/// A place worth cleaning up, such as a cache folder or the Trash.
pub(crate) struct Notable {
    pub(crate) path: std::path::PathBuf,
    pub(crate) label: String,
    /// Worth measuring when no scan has covered it yet.
    pub(crate) measure: bool,
    /// Set when the system reports the size itself, which beats a scan or a walk.
    pub(crate) bytes: Option<u64>,
}

/// A disk the user can open from the top level.
pub(crate) struct Volume {
    pub(crate) path: std::path::PathBuf,
    pub(crate) label: String,
    pub(crate) total: u64,
    pub(crate) available: u64,
    /// Why its capacity could not be read.
    pub(crate) error: Option<String>,
}

/// Where Claude Code's temp tree can be: `child` under `CLAUDE_CODE_TMPDIR` when that is set
/// (along with the folder it names), otherwise `child` under each of the usual `bases`.
pub(crate) fn claude_temp_dirs_in(
    tmpdir: Option<&std::path::Path>,
    child: &str,
    bases: &[std::path::PathBuf],
) -> Vec<std::path::PathBuf> {
    match tmpdir {
        Some(dir) => vec![dir.to_path_buf(), dir.join(child)],
        None => bases.iter().map(|base| base.join(child)).collect(),
    }
}

/// `CLAUDE_CODE_TMPDIR`, when set to something.
pub(crate) fn claude_tmpdir_var() -> Option<std::path::PathBuf> {
    std::env::var_os("CLAUDE_CODE_TMPDIR")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

pub(crate) fn lowercase(path: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(path.to_string_lossy().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn claudes_temp_tree_is_a_child_of_the_tmpdir_variable() {
        let dir = Path::new("scratch");
        let base = PathBuf::from("tmp");
        let bases = [base.clone()];
        assert_eq!(
            claude_temp_dirs_in(Some(dir), "claude-501", &bases),
            [dir.to_path_buf(), dir.join("claude-501")]
        );
        assert_eq!(
            claude_temp_dirs_in(None, "claude", &bases),
            [base.join("claude")]
        );
    }
}
