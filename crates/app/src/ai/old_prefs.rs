//! Reads what the panel remembered in the earlier Tauri app, which kept it in its web view's local storage.

use super::prefs::{ModelPick, Saved};
use super::providers::ProviderId;

const PREFIX: &str = "aiAdvisor.";

/// `None` when there is nothing to take over.
pub fn read() -> Option<Saved> {
    saved(system::items()?)
}

fn saved(items: Vec<(String, String)>) -> Option<Saved> {
    let mut saved = Saved::default();
    for (key, value) in items {
        let Some(name) = key.strip_prefix(PREFIX) else {
            continue;
        };
        if name == "width" {
            saved.width = value.parse().ok().filter(|width: &f32| width.is_finite());
        } else if let Some(id) = name.strip_prefix("model.")
            && ProviderId::ALL.iter().any(|provider| provider.id() == id)
            && let Ok(pick) = serde_json::from_str::<ModelPick>(&value)
        {
            saved.models.insert(id.into(), pick);
        }
    }
    (saved.width.is_some() || !saved.models.is_empty()).then_some(saved)
}

/// Little-endian, as both web views store it.
fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes(*unit))
        .collect();
    String::from_utf16_lossy(&units)
}

/// WebKit keeps a SQLite file per origin.
#[cfg(target_os = "macos")]
mod system {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// The installed app, then one run without its bundle, which WebKit files under its own name.
    const APPS: [&str; 2] = ["com.jonathankwok.storage-saver", "storage-saver"];

    pub fn items() -> Option<Vec<(String, String)>> {
        let webkit = PathBuf::from(std::env::var_os("HOME")?).join("Library/WebKit");
        APPS.iter().find_map(|app| {
            let site_data = webkit.join(app).join("WebsiteData/Default");
            let items: Vec<_> = databases(&site_data)
                .iter()
                .filter_map(|file| read(file))
                .flatten()
                .collect();
            (!items.is_empty()).then_some(items)
        })
    }

    /// At `<origin>/<origin>/LocalStorage`, the latest used last, so that it wins.
    fn databases(site_data: &Path) -> Vec<PathBuf> {
        let folders = |dir: &Path| {
            let entries = fs::read_dir(dir).into_iter().flatten().flatten();
            entries.map(|entry| entry.path()).collect::<Vec<_>>()
        };
        let mut files: Vec<_> = folders(site_data)
            .iter()
            .flat_map(|origin| folders(origin))
            .map(|origin| origin.join("LocalStorage/localstorage.sqlite3"))
            .filter_map(|file| Some((fs::metadata(&file).ok()?.modified().ok()?, file)))
            .collect();
        files.sort();
        files.into_iter().map(|(_, file)| file).collect()
    }

    /// Uses the `sqlite3` that comes with macOS, as this runs once.
    pub(super) fn read(file: &Path) -> Option<Vec<(String, String)>> {
        let query = "SELECT key, hex(value) FROM ItemTable WHERE key LIKE 'aiAdvisor.%'";
        let output = Command::new("/usr/bin/sqlite3")
            .args(["-init", "/dev/null", "-batch", "-readonly", "-list"])
            .args(["-separator", "|"])
            .arg(file)
            .arg(query)
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        let rows = String::from_utf8(output.stdout).ok()?;
        let items = rows.lines().filter_map(|row| {
            let (key, hex) = row.split_once('|')?;
            Some((key.into(), super::utf16(&bytes(hex)?)))
        });
        Some(items.collect())
    }

    fn bytes(hex: &str) -> Option<Vec<u8>> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
            .collect()
    }
}

/// WebView2 keeps one LevelDB database, as Chromium does.
#[cfg(windows)]
mod system {
    use std::path::PathBuf;

    pub fn items() -> Option<Vec<(String, String)>> {
        let database = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("com.jonathankwok.storage-saver/EBWebView/Default/Local Storage/leveldb");
        super::chromium::read(&database)
    }
}

#[cfg(any(windows, test))]
mod chromium {
    use std::fs;
    use std::path::Path;

    use rusty_leveldb::{DB, LdbIterator as _, Options};

    /// Where the installed app's pages come from. A development build has another.
    const ORIGIN: &str = "_http://tauri.localhost";

    /// Reads a copy, as opening a database changes it, and the old app may have it open.
    pub fn read(database: &Path) -> Option<Vec<(String, String)>> {
        let files = fs::read_dir(database).ok()?;
        let copy = std::env::temp_dir().join(format!("storage-saver-{}", std::process::id()));
        fs::create_dir_all(&copy).ok()?;
        for file in files.flatten() {
            // Its lock cannot be read while it is held.
            if file.file_name() != "LOCK" {
                fs::copy(file.path(), copy.join(file.file_name())).ok();
            }
        }
        let items = items(&copy);
        fs::remove_dir_all(&copy).ok();
        items
    }

    fn items(database: &Path) -> Option<Vec<(String, String)>> {
        let options = Options {
            create_if_missing: false,
            ..Default::default()
        };
        let mut database = DB::open(database, options).ok()?;
        let mut rows = database.new_iter().ok()?;
        let mut items = Vec::new();
        while let Some((key, value)) = rows.next() {
            // The origin, a NUL, then the key itself.
            let Some(end) = key.iter().position(|byte| *byte == 0) else {
                continue;
            };
            if let (Some(name), Some(value)) = (text(&key[end + 1..]), text(&value)) {
                items.push((key[..end] == *ORIGIN.as_bytes(), name, value));
            }
        }
        // Last, so that the installed app wins.
        items.sort_by_key(|(installed, ..)| *installed);
        Some(
            items
                .into_iter()
                .map(|(_, name, value)| (name, value))
                .collect(),
        )
    }

    /// The first byte says how the rest is written.
    fn text(stored: &[u8]) -> Option<String> {
        match stored.split_first()? {
            (0, rest) => Some(super::utf16(rest)),
            (1, rest) => Some(rest.iter().copied().map(char::from).collect()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn pick(model: &str, effort: Option<&str>) -> ModelPick {
        ModelPick {
            model: Some(model.into()),
            effort: effort.map(Into::into),
        }
    }

    /// Written by Chrome 159, which was closed and opened again to get every kind of file.
    #[test]
    fn reads_what_chromium_wrote() {
        let database = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/local-storage");
        let saved = saved(chromium::read(&database).unwrap()).unwrap();
        assert_eq!(saved.width, Some(512.0));
        assert_eq!(saved.models["claude"], pick("opus", Some("High")));
        assert_eq!(saved.models["cursor"], pick("modèle-東", None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_what_webkit_wrote() {
        use std::process::Command;

        let file = std::env::temp_dir().join(format!("old-prefs-{}.db", std::process::id()));
        std::fs::remove_file(&file).ok();
        let blob = |text: &str| -> String {
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .map(|byte| format!("{byte:02X}"))
                .collect()
        };
        let sql = format!(
            "CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, \
             value BLOB NOT NULL ON CONFLICT FAIL); \
             INSERT INTO ItemTable VALUES ('aiAdvisor.width', x'{}'), \
             ('aiAdvisor.model.cursor', x'{}'), ('other', x'00');",
            blob("440"),
            blob(r#"{"model":"modèle-東","effort":null}"#),
        );
        let made = Command::new("/usr/bin/sqlite3")
            .arg(&file)
            .arg(sql)
            .status();
        assert!(made.unwrap().success());
        let saved = saved(system::read(&file).unwrap()).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(saved.width, Some(440.0));
        assert_eq!(saved.models["cursor"], pick("modèle-東", None));
    }

    #[test]
    fn unusable_values_are_left_out() {
        let items = |items: &[(&str, &str)]| {
            let items = items
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()));
            saved(items.collect())
        };
        assert!(items(&[]).is_none());
        assert!(
            items(&[
                ("aiAdvisor.width", "wide"),
                ("aiAdvisor.model.claude", "null"),
                ("aiAdvisor.model.other", "{}"),
                ("width", "400"),
            ])
            .is_none()
        );
    }
}
