//! Package manager and developer tool cache discovery.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[cfg(windows)]
use crate::platform;
use crate::scan;

use super::types::{DevEnv, DevGroup, DevItem, DevItemKind, DevSafety, ReclaimableSize};

/// Optional environment variable overrides for cache locations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CacheOverrides {
    pub(crate) pnpm_home: Option<PathBuf>,
    pub(crate) npm_config_cache: Option<PathBuf>,
    pub(crate) cargo_home: Option<PathBuf>,
    pub(crate) uv_cache_dir: Option<PathBuf>,
    pub(crate) bun_install: Option<PathBuf>,
    pub(crate) gradle_user_home: Option<PathBuf>,
    pub(crate) gomodcache: Option<PathBuf>,
    pub(crate) gopath: Option<PathBuf>,
}

impl CacheOverrides {
    pub(crate) fn current() -> Self {
        Self {
            pnpm_home: env_path("PNPM_HOME"),
            npm_config_cache: env_path("NPM_CONFIG_CACHE"),
            cargo_home: env_path("CARGO_HOME"),
            uv_cache_dir: env_path("UV_CACHE_DIR"),
            bun_install: env_path("BUN_INSTALL"),
            gradle_user_home: env_path("GRADLE_USER_HOME"),
            gomodcache: env_path("GOMODCACHE"),
            gopath: env_path("GOPATH"),
        }
    }
}

pub(crate) fn detect_caches_with(env: &DevEnv, overrides: &CacheOverrides) -> Vec<DevItem> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();

    // Command caches (cleanup delegated to the owning tool).
    let mut pnpm_candidates = Vec::new();
    if let Some(pnpm_home) = &overrides.pnpm_home {
        pnpm_candidates.push(pnpm_home.join("store"));
    }
    if let Some(home) = &env.home {
        pnpm_candidates.push(home.join("Library").join("pnpm").join("store"));
    }
    if let Some(xdg_data) = &env.xdg_data_home {
        pnpm_candidates.push(xdg_data.join("pnpm").join("store"));
    }
    if let Some(local_app_data) = &env.local_app_data {
        pnpm_candidates.push(local_app_data.join("pnpm").join("store"));
    }
    emit_candidates(
        &pnpm_candidates,
        CacheMeta {
            title: "pnpm store",
            subtitle: "Shared by your projects",
            explanation: "Let pnpm remove only the packages no project uses.",
            command: Some("pnpm store prune"),
        },
        &mut seen,
        &mut items,
    );

    if let Some(home) = &env.home {
        let homebrew_cache = home.join("Library").join("Caches").join("Homebrew");
        emit_candidates(
            &[homebrew_cache],
            CacheMeta {
                title: "Homebrew downloads",
                subtitle: "Old installers",
                explanation: "Let Homebrew decide which downloaded bottles and casks are out of date.",
                command: Some("brew cleanup"),
            },
            &mut seen,
            &mut items,
        );
    }

    // Safe caches (re-downloaded or rebuilt automatically when needed).
    let mut npm_candidates = Vec::new();
    // An override can name any folder, so only what is clearly a cache inside it is offered.
    if let Some(npm_cache) = &overrides.npm_config_cache
        && is_real_dir(npm_cache)
    {
        npm_candidates.push(npm_cache.join("_cacache"));
    }
    if let Some(home) = &env.home {
        npm_candidates.push(home.join(".npm").join("_cacache"));
    }
    if let Some(local_app_data) = &env.local_app_data {
        npm_candidates.push(local_app_data.join("npm-cache"));
    }
    emit_candidates(
        &npm_candidates,
        CacheMeta {
            title: "npm cache",
            subtitle: "Downloaded again when needed",
            explanation: "Cached tarballs from npm installs. npm downloads packages again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    if let Some(home) = &env.home {
        emit_candidates(
            &[home.join(".npm").join("_npx")],
            CacheMeta {
                title: "npx cache",
                subtitle: "Temporary CLI packages",
                explanation: "Cached packages downloaded for one-off npx commands. They are downloaded again when run.",
                command: None,
            },
            &mut seen,
            &mut items,
        );
    }

    let mut cargo_candidates = Vec::new();
    if let Some(cargo_home) = &overrides.cargo_home {
        cargo_candidates.push(cargo_home.join("registry"));
    }
    if let Some(home) = &env.home {
        cargo_candidates.push(home.join(".cargo").join("registry"));
    }
    emit_candidates(
        &cargo_candidates,
        CacheMeta {
            title: "Cargo registry",
            subtitle: "Downloaded again when needed",
            explanation: "Downloaded crate sources and archives. Cargo fetches them again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut uv_candidates = Vec::new();
    if let Some(uv_cache) = &overrides.uv_cache_dir
        && looks_like_uv_cache(uv_cache)
    {
        uv_candidates.push(uv_cache.clone());
    }
    if let Some(home) = &env.home {
        uv_candidates.push(home.join("Library").join("Caches").join("uv"));
    }
    if let Some(xdg_cache) = &env.xdg_cache_home {
        uv_candidates.push(xdg_cache.join("uv"));
    }
    if let Some(local_app_data) = &env.local_app_data {
        uv_candidates.push(local_app_data.join("uv").join("cache"));
    }
    emit_candidates(
        &uv_candidates,
        CacheMeta {
            title: "uv cache",
            subtitle: "Downloaded again when needed",
            explanation: "Cached Python packages and wheels downloaded by uv. They are downloaded again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut pip_candidates = Vec::new();
    if let Some(home) = &env.home {
        pip_candidates.push(home.join("Library").join("Caches").join("pip"));
    }
    if let Some(xdg_cache) = &env.xdg_cache_home {
        pip_candidates.push(xdg_cache.join("pip"));
    }
    if let Some(local_app_data) = &env.local_app_data {
        pip_candidates.push(local_app_data.join("pip").join("Cache"));
    }
    emit_candidates(
        &pip_candidates,
        CacheMeta {
            title: "pip cache",
            subtitle: "Downloaded again when needed",
            explanation: "Cached Python packages and wheels downloaded by pip. They are downloaded again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut bun_candidates = Vec::new();
    if let Some(bun_install) = &overrides.bun_install {
        bun_candidates.push(bun_install.join("install").join("cache"));
    }
    if let Some(home) = &env.home {
        bun_candidates.push(home.join(".bun").join("install").join("cache"));
    }
    emit_candidates(
        &bun_candidates,
        CacheMeta {
            title: "Bun cache",
            subtitle: "Downloaded again when needed",
            explanation: "Cached packages downloaded by Bun. They are downloaded again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut gradle_candidates = Vec::new();
    if let Some(gradle_home) = &overrides.gradle_user_home {
        gradle_candidates.push(gradle_home.join("caches"));
    }
    if let Some(home) = &env.home {
        gradle_candidates.push(home.join(".gradle").join("caches"));
    }
    emit_candidates(
        &gradle_candidates,
        CacheMeta {
            title: "Gradle caches",
            subtitle: "Downloaded again when needed",
            explanation: "Downloaded Gradle artifacts and build caches. Gradle downloads or rebuilds them when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut go_candidates = Vec::new();
    if let Some(gomodcache) = &overrides.gomodcache
        && is_real_dir(&gomodcache.join("cache").join("download"))
    {
        go_candidates.push(gomodcache.clone());
    }
    if let Some(gopath) = &overrides.gopath {
        go_candidates.push(gopath.join("pkg").join("mod"));
    }
    if let Some(home) = &env.home {
        go_candidates.push(home.join("go").join("pkg").join("mod"));
    }
    emit_candidates(
        &go_candidates,
        CacheMeta {
            title: "Go module cache",
            subtitle: "Downloaded again when needed",
            explanation: "Downloaded Go module sources. Go fetches them again when needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    let mut t3_updater_candidates = Vec::new();
    if let Some(home) = &env.home {
        t3_updater_candidates.push(home.join("Library").join("Caches").join("t3code-updater"));
    }
    if let Some(local_app_data) = &env.local_app_data {
        t3_updater_candidates.push(local_app_data.join("t3code-updater"));
    }
    emit_candidates(
        &t3_updater_candidates,
        CacheMeta {
            title: "T3 Code updater",
            subtitle: "Downloaded updates",
            explanation: "Cached T3 Code update installers. They are downloaded again if an update is needed.",
            command: None,
        },
        &mut seen,
        &mut items,
    );

    items
}

/// uv tags its cache folder and keeps versioned buckets such as `wheels-v5` in it.
fn looks_like_uv_cache(dir: &Path) -> bool {
    if !is_real_dir(dir) {
        return false;
    }
    if fs::symlink_metadata(dir.join("CACHEDIR.TAG")).is_ok_and(|meta| meta.is_file()) {
        return true;
    }
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_type().is_ok_and(|ft| ft.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .and_then(|name| name.rsplit_once("-v"))
                    .is_some_and(|(bucket, version)| {
                        !bucket.is_empty()
                            && !version.is_empty()
                            && version.bytes().all(|b| b.is_ascii_digit())
                    })
        })
    })
}

struct CacheMeta<'a> {
    title: &'a str,
    subtitle: &'a str,
    explanation: &'a str,
    command: Option<&'a str>,
}

fn emit_candidates(
    candidates: &[PathBuf],
    meta: CacheMeta<'_>,
    seen: &mut HashSet<PathBuf>,
    items: &mut Vec<DevItem>,
) {
    for candidate in candidates {
        if !is_real_dir(candidate) {
            continue;
        }
        let key = canonical_key(candidate);
        if !seen.insert(key) {
            continue;
        }

        let (safety, reclaimable) = if meta.command.is_some() {
            (DevSafety::Command, ReclaimableSize::NotApplicable)
        } else {
            (DevSafety::Safe, ReclaimableSize::Measuring)
        };

        let path_str = candidate.to_string_lossy().into_owned();
        items.push(DevItem {
            id: path_str.clone(),
            group: DevGroup::PackageCaches,
            kind: DevItemKind::PackageCache,
            title: meta.title.into(),
            subtitle: meta.subtitle.into(),
            explanation: meta.explanation.into(),
            path: Some(path_str),
            safety,
            command: meta.command.map(str::to_owned),
            allocated_bytes: scan::stored_size(candidate),
            reclaimable,
            modified: modified_secs(candidate),
            evidence: None,
        });
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn canonical_key(path: &Path) -> PathBuf {
    let resolved = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        platform::lowercase(&resolved)
    }
    #[cfg(not(windows))]
    {
        resolved
    }
}

fn modified_secs(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "storage-saver-caches-test-{}-{}-{}",
            label,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_env(home: PathBuf) -> DevEnv {
        DevEnv {
            home: Some(home),
            temp_dir: None,
            shared_tmp: None,
            claude_config_dir: None,
            claude_tmp_dir: None,
            codex_home: None,
            pi_dir: None,
            xdg_cache_home: None,
            xdg_data_home: None,
            local_app_data: None,
            uid: None,
            now_secs: 1_700_000_000,
        }
    }

    #[test]
    fn detects_existing_command_and_safe_caches_with_dedup() {
        let home = make_temp_dir("detect");
        let pnpm_store = home.join("Library").join("pnpm").join("store");
        let cargo_reg = home.join(".cargo").join("registry");
        let uv_cache = home.join("Library").join("Caches").join("uv");
        let brew = home.join("Library").join("Caches").join("Homebrew");
        let npm = home.join(".npm").join("_cacache");
        let npx = home.join(".npm").join("_npx");
        let pip = home.join("Library").join("Caches").join("pip");
        let bun = home.join(".bun").join("install").join("cache");
        let gradle = home.join(".gradle").join("caches");
        let gomod = home.join("go").join("pkg").join("mod");
        let t3_updater = home.join("Library").join("Caches").join("t3code-updater");

        for dir in [
            &pnpm_store,
            &cargo_reg,
            &uv_cache,
            &brew,
            &npm,
            &npx,
            &pip,
            &bun,
            &gradle,
            &gomod,
            &t3_updater,
        ] {
            fs::create_dir_all(dir).unwrap();
        }

        let mut env = test_env(home.clone());
        env.xdg_cache_home = Some(home.join("Library").join("Caches"));
        env.xdg_data_home = Some(home.join("Library"));

        let overrides = CacheOverrides {
            pnpm_home: Some(home.join("Library").join("pnpm")),
            npm_config_cache: Some(home.join(".npm")),
            cargo_home: Some(home.join(".cargo")),
            uv_cache_dir: Some(uv_cache.clone()),
            bun_install: Some(home.join(".bun")),
            gradle_user_home: Some(home.join(".gradle")),
            gomodcache: Some(gomod.clone()),
            gopath: Some(home.join("go")),
        };

        let items = detect_caches_with(&env, &overrides);
        assert_eq!(items.len(), 11, "{items:?}");

        let pnpm = items.iter().find(|i| i.title == "pnpm store").unwrap();
        assert_eq!(pnpm.safety, DevSafety::Command);
        assert_eq!(pnpm.command.as_deref(), Some("pnpm store prune"));
        assert_eq!(pnpm.reclaimable, ReclaimableSize::NotApplicable);

        let brew_item = items
            .iter()
            .find(|i| i.title == "Homebrew downloads")
            .unwrap();
        assert_eq!(brew_item.safety, DevSafety::Command);
        assert_eq!(brew_item.command.as_deref(), Some("brew cleanup"));

        let cargo_item = items.iter().find(|i| i.title == "Cargo registry").unwrap();
        assert_eq!(cargo_item.safety, DevSafety::Safe);
        assert_eq!(cargo_item.reclaimable, ReclaimableSize::Measuring);
        assert!(cargo_item.command.is_none());

        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn overrides_are_offered_only_with_evidence_of_a_cache() {
        let home = make_temp_dir("overrides");
        let npm = home.join("custom-npm");
        let uv = home.join("custom-uv");
        let go = home.join("custom-go");
        for dir in [&npm, &uv, &go] {
            fs::create_dir_all(dir.join("my-project")).unwrap();
        }
        let overrides = CacheOverrides {
            npm_config_cache: Some(npm.clone()),
            uv_cache_dir: Some(uv.clone()),
            gomodcache: Some(go.clone()),
            ..CacheOverrides::default()
        };
        let env = test_env(home.clone());
        let paths = || -> Vec<String> {
            detect_caches_with(&env, &overrides)
                .into_iter()
                .filter_map(|item| item.path)
                .collect()
        };
        let text = |path: &Path| path.to_string_lossy().into_owned();
        assert_eq!(paths(), Vec::<String>::new());

        fs::create_dir_all(npm.join("_cacache")).unwrap();
        fs::create_dir_all(uv.join("wheels-v5")).unwrap();
        fs::create_dir_all(go.join("cache").join("download")).unwrap();
        assert_eq!(paths(), [text(&npm.join("_cacache")), text(&uv), text(&go)]);

        fs::remove_dir_all(uv.join("wheels-v5")).unwrap();
        assert!(!paths().contains(&text(&uv)));
        fs::write(uv.join("CACHEDIR.TAG"), b"tag").unwrap();
        assert!(paths().contains(&text(&uv)));

        let _ = fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn ignores_symlinked_cache_directories() {
        use std::os::unix::fs::symlink;

        let home = make_temp_dir("symlink");
        let target = make_temp_dir("target");
        fs::create_dir_all(home.join(".cargo")).unwrap();
        symlink(&target, home.join(".cargo").join("registry")).unwrap();

        let items = detect_caches_with(&test_env(home.clone()), &CacheOverrides::default());
        assert!(items.is_empty(), "{items:?}");

        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(&target);
    }
}
