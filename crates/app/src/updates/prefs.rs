//! Whether to look for updates, remembered between runs.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths::Os;

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    automatic: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self { automatic: true }
    }
}

pub struct Prefs {
    /// `None` remembers only until the app closes.
    file: Option<PathBuf>,
    saved: Saved,
}

impl Prefs {
    pub fn load() -> Self {
        // Tests must not touch the user's own file.
        let dir = Os::current().app_data_dir().filter(|_| !cfg!(test));
        Self::at(dir.map(|dir| dir.join("updates.json")))
    }

    /// Starts at the defaults when `file` cannot be read.
    pub fn at(file: Option<PathBuf>) -> Self {
        let saved = file
            .as_ref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self { file, saved }
    }

    pub fn automatic(&self) -> bool {
        self.saved.automatic
    }

    /// Not remembering the choice is fine, so a failure is ignored.
    pub fn set_automatic(&mut self, automatic: bool) {
        self.saved.automatic = automatic;
        let (Some(file), Ok(json)) = (&self.file, serde_json::to_vec(&self.saved)) else {
            return;
        };
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).ok();
        }
        fs::write(file, json).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_unless_that_was_turned_off() {
        let dir =
            std::env::temp_dir().join(format!("storage-saver-updates-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let file = dir.join("updates.json");

        let mut prefs = Prefs::at(Some(file.clone()));
        assert!(prefs.automatic());
        prefs.set_automatic(false);
        assert!(!Prefs::at(Some(file.clone())).automatic());

        fs::write(&file, "{not json").unwrap();
        assert!(Prefs::at(Some(file)).automatic());
        fs::remove_dir_all(dir).unwrap();
    }
}
