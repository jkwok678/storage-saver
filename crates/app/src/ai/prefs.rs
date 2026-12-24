//! What the panel remembers between runs: its width, and the model picked for each provider.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::old_prefs;
use super::providers::ProviderId;
use crate::paths::Os;

/// The model (by key) and effort (by label) picked for one provider.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ModelPick {
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Saved {
    pub width: Option<f32>,
    pub models: BTreeMap<String, ModelPick>,
    /// Whether the Tauri app's choices are in here, so that they are taken over only once.
    imported: bool,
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
        let mut prefs = Self::at(dir.map(|dir| dir.join("ai-advisor.json")));
        if prefs.file.is_some() && !prefs.saved.imported {
            prefs.import(old_prefs::read());
        }
        prefs
    }

    /// Fills in what was not chosen in this app yet.
    fn import(&mut self, old: Option<Saved>) {
        let Some(old) = old else {
            return;
        };
        self.saved.width = self.saved.width.or(old.width);
        for (provider, pick) in old.models {
            self.saved.models.entry(provider).or_insert(pick);
        }
        self.saved.imported = true;
        self.save();
    }

    /// Starts at the defaults when `file` cannot be read.
    fn at(file: Option<PathBuf>) -> Self {
        let saved = file
            .as_ref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        Self { file, saved }
    }

    pub fn width(&self) -> Option<f32> {
        self.saved.width
    }

    pub fn set_width(&mut self, width: f32) {
        self.saved.width = Some(width);
        self.save();
    }

    pub fn pick(&self, provider: ProviderId) -> ModelPick {
        self.saved
            .models
            .get(provider.id())
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_pick(&mut self, provider: ProviderId, pick: ModelPick) {
        self.saved.models.insert(provider.id().into(), pick);
        self.save();
    }

    /// Not remembering a choice is fine, so a failure is ignored.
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

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("storage-saver-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        dir.join("ai-advisor.json")
    }

    #[test]
    fn remembers_the_width_and_a_pick_per_provider() {
        let file = temp_file("prefs");
        let pick = ModelPick {
            model: Some("opus".into()),
            effort: Some("High".into()),
        };
        let mut prefs = Prefs::at(Some(file.clone()));
        prefs.set_width(480.0);
        prefs.set_pick(ProviderId::Claude, pick.clone());

        let prefs = Prefs::at(Some(file.clone()));
        assert_eq!(prefs.width(), Some(480.0));
        assert_eq!(prefs.pick(ProviderId::Claude), pick);
        assert_eq!(prefs.pick(ProviderId::Cursor), ModelPick::default());
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_old_apps_choices_only_fill_gaps() {
        let file = temp_file("import");
        let pick = |model: &str| ModelPick {
            model: Some(model.into()),
            effort: None,
        };
        let mut prefs = Prefs::at(Some(file.clone()));
        prefs.import(None);
        assert!(!prefs.saved.imported);
        prefs.set_pick(ProviderId::Claude, pick("new"));
        prefs.import(Some(Saved {
            width: Some(500.0),
            models: ["claude", "cursor"]
                .map(|id| (id.into(), pick("old")))
                .into(),
            ..Saved::default()
        }));

        let prefs = Prefs::at(Some(file.clone()));
        assert!(prefs.saved.imported);
        assert_eq!(prefs.width(), Some(500.0));
        assert_eq!(prefs.pick(ProviderId::Claude), pick("new"));
        assert_eq!(prefs.pick(ProviderId::Cursor), pick("old"));
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_unreadable_file_gives_the_defaults() {
        let file = temp_file("bad-prefs");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{not json").unwrap();
        let prefs = Prefs::at(Some(file.clone()));
        assert_eq!(prefs.width(), None);
        assert_eq!(prefs.pick(ProviderId::Claude), ModelPick::default());
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
