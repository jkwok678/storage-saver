//! Updates from the project's GitHub releases.
//!
//! The release workflow (`.github/workflows/release.yml`) publishes `latest.json`, which names the
//! newest version and holds the signature of each download.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use cargo_packager_updater::{Config, Update, UpdaterBuilder};

use super::{CURRENT_VERSION, UpdateSource};

/// Drafts and pre-releases are never the latest release. Replaced at build time to test updating.
const MANIFEST_URL: &str = match option_env!("STORAGE_SAVER_UPDATE_URL") {
    Some(url) => url,
    None => {
        "https://github.com/jkwok678/storage-saver-for-developers/releases/latest/download/latest.json"
    }
};

/// The key that updates have to be signed with. Only the release workflow sets it, from
/// `packaging/update-key.pub`, so that other builds never replace themselves.
const PUBLIC_KEY: Option<&str> = option_env!("STORAGE_SAVER_UPDATE_KEY");

#[derive(Default)]
struct Found {
    update: Option<Update>,
    /// Its verified package.
    package: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct GitHubReleases {
    found: Mutex<Found>,
}

impl GitHubReleases {
    fn found(&self) -> std::sync::MutexGuard<'_, Found> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl UpdateSource for GitHubReleases {
    fn obstacle(&self) -> Option<String> {
        let installed = PUBLIC_KEY.is_some()
            && std::env::current_exe().is_ok_and(|exe| installation(&exe).is_some());
        if !installed {
            return Some("This copy was not installed from a release, so it cannot update.".into());
        }
        #[cfg(target_os = "macos")]
        if std::env::current_exe().is_ok_and(|exe| on_read_only_volume(&exe)) {
            return Some("To get updates, move Storage Saver to the Applications folder.".into());
        }
        None
    }

    fn check(&self) -> Result<Option<String>, String> {
        let config = Config {
            endpoints: vec![MANIFEST_URL.parse().map_err(text)?],
            pubkey: PUBLIC_KEY.unwrap_or_default().into(),
            // The default on Windows shows the installer's progress and starts the app again.
            windows: None,
        };
        let update = UpdaterBuilder::new(CURRENT_VERSION.parse().map_err(text)?, config)
            .header("User-Agent", "storage-saver")
            .and_then(UpdaterBuilder::build)
            .and_then(|updater| updater.check())
            .map_err(text)?;
        let version = update.as_ref().map(|update| update.version.clone());
        *self.found() = Found {
            update,
            package: None,
        };
        Ok(version)
    }

    fn download(&self, on_progress: &dyn Fn(u8)) -> Result<(), String> {
        let update = self.found().update.clone().ok_or("Check again first.")?;
        let (received, shown) = (Cell::new(0), Cell::new(0));
        let package = update
            .download_extended(
                |bytes, total| {
                    received.set(received.get() + bytes as u64);
                    let percent = percent(received.get(), total);
                    if percent != shown.replace(percent) {
                        on_progress(percent);
                    }
                },
                || {},
            )
            .map_err(text)?;
        self.found().package = Some(package);
        Ok(())
    }

    fn install(&self) -> Result<(), String> {
        let (update, package) = {
            let found = self.found();
            (found.update.clone(), found.package.clone())
        };
        let (update, package) = update.zip(package).ok_or("Download it again first.")?;
        update.install(package).map_err(text)
    }
}

fn text(error: impl ToString) -> String {
    error.to_string()
}

fn percent(received: u64, total: Option<u64>) -> u8 {
    match total {
        Some(total) if total > 0 => (received.saturating_mul(100) / total).min(100) as u8,
        _ => 0,
    }
}

/// What an update replaces, if `exe` was installed. The updater would otherwise replace the whole
/// folder that holds `exe`, such as `target/release`.
fn installation(exe: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let dir = exe.parent()?;
        return dir.join("uninstall.exe").exists().then(|| dir.into());
    }
    let contents = exe.parent()?.strip_suffix_dir("MacOS")?;
    let app = contents.strip_suffix_dir("Contents")?;
    app.extension()
        .is_some_and(|extension| extension == "app")
        .then(|| app.into())
}

trait StripSuffixDir {
    /// The folder above, if this one is called `name`.
    fn strip_suffix_dir(&self, name: &str) -> Option<&Path>;
}

impl StripSuffixDir for Path {
    fn strip_suffix_dir(&self, name: &str) -> Option<&Path> {
        self.parent().filter(|_| self.ends_with(name))
    }
}

/// True on the disk image, and for a download that macOS runs from a hidden read-only copy because
/// it was never moved.
#[cfg(target_os = "macos")]
fn on_read_only_volume(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;

    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path` ends in NUL, and `volume` is only read once `statfs` has filled it in.
    unsafe {
        libc::statfs(path.as_ptr(), volume.as_mut_ptr()) == 0
            && volume.assume_init().f_flags & libc::MNT_RDONLY as u32 != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_needs_a_known_size() {
        assert_eq!(percent(50, None), 0);
        assert_eq!(percent(50, Some(0)), 0);
        assert_eq!(percent(50, Some(200)), 25);
        assert_eq!(percent(300, Some(200)), 100);
    }

    #[test]
    fn a_build_without_a_key_cannot_update() {
        assert!(GitHubReleases::default().obstacle().is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_an_app_bundle_is_replaced() {
        let app = |exe: &str| installation(Path::new(exe));
        assert_eq!(
            app("/Applications/Storage Saver.app/Contents/MacOS/storage-saver-gpui"),
            Some("/Applications/Storage Saver.app".into())
        );
        assert_eq!(app("/code/target/release/storage-saver-gpui"), None);
        assert_eq!(app("/code/Contents/MacOS/storage-saver-gpui"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_that_can_be_written_to_is_not_read_only() {
        assert!(!on_read_only_volume(&std::env::temp_dir()));
        // The system's own volume.
        assert!(on_read_only_volume(Path::new("/")));
    }

    #[cfg(windows)]
    #[test]
    fn only_an_installed_copy_is_replaced() {
        let dir = std::env::temp_dir().join(format!("storage-saver-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("storage-saver-gpui.exe");
        assert_eq!(installation(&exe), None);
        std::fs::write(dir.join("uninstall.exe"), "").unwrap();
        assert_eq!(installation(&exe), Some(dir.clone()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
