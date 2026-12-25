//! The folders added to the project search, remembered between runs.

use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths::Os;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    project_roots: Vec<PathBuf>,
}

pub struct Prefs {
    /// `None` remembers only until the view closes.
    file: Option<PathBuf>,
    saved: Saved,
}

impl Prefs {
    pub fn load() -> Self {
        // Tests must not touch the user's own file.
        let dir = Os::current().app_data_dir().filter(|_| !cfg!(test));
        Self::at(dir.map(|dir| dir.join("developer.json")))
    }

    /// Starts empty when `file` cannot be read.
    pub fn at(file: Option<PathBuf>) -> Self {
        let saved = file
            .as_ref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self { file, saved }
    }

    pub fn project_roots(&self) -> &[PathBuf] {
        &self.saved.project_roots
    }

    /// False when the folder was already listed.
    pub fn add_project_root(&mut self, root: PathBuf) -> bool {
        if self.saved.project_roots.contains(&root) {
            return false;
        }
        self.saved.project_roots.push(root);
        self.save();
        true
    }

    pub fn remove_project_root(&mut self, root: &PathBuf) {
        self.saved.project_roots.retain(|each| each != root);
        self.save();
    }

    /// Not remembering the folders is fine, so a failure is ignored.
    fn save(&self) {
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
    fn remembers_added_folders_once_until_removed() {
        let dir =
            std::env::temp_dir().join(format!("storage-saver-developer-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let file = dir.join("developer.json");
        let root = dir.join("code");

        let mut prefs = Prefs::at(Some(file.clone()));
        assert!(prefs.project_roots().is_empty());
        assert!(prefs.add_project_root(root.clone()));
        assert!(!prefs.add_project_root(root.clone()));
        assert_eq!(
            Prefs::at(Some(file.clone())).project_roots(),
            std::slice::from_ref(&root)
        );

        prefs.remove_project_root(&root);
        assert!(Prefs::at(Some(file.clone())).project_roots().is_empty());

        fs::write(&file, "{not json").unwrap();
        assert!(Prefs::at(Some(file)).project_roots().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
