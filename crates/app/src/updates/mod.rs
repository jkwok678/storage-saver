//! Updating the app: finding a newer release, downloading it, and starting it.
//!
//! Nothing is downloaded or installed until the user asks for it.

mod github;
mod prefs;
#[cfg(test)]
pub mod tests;

use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, Entity, Task};

pub use github::GitHubReleases;
use prefs::Prefs;

use crate::state::AppState;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where updates come from. Tests answer with a fake.
///
/// `check`, `download` and `install` block, and each acts on what the one before it found.
pub trait UpdateSource: Send + Sync {
    /// Why this copy of the app cannot update itself, if it cannot.
    fn obstacle(&self) -> Option<String>;

    /// The version of the latest release, if it is newer than this one.
    fn check(&self) -> Result<Option<String>, String>;

    /// Reports the percentage done, and fails unless the download is signed with our key.
    fn download(&self, on_progress: &dyn Fn(u8)) -> Result<(), String>;

    /// Puts the download in place of this app. On Windows the installer takes over, so this ends
    /// the process instead of returning.
    fn install(&self) -> Result<(), String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Not checked yet.
    Unknown,
    Checking,
    UpToDate,
    Available(String),
    /// The version, and the percentage done.
    Downloading(String, u8),
    Ready(String),
    Installing(String),
}

impl Status {
    /// The newer version, however far along it is.
    pub fn version(&self) -> Option<&str> {
        match self {
            Self::Unknown | Self::Checking | Self::UpToDate => None,
            Self::Available(version)
            | Self::Downloading(version, _)
            | Self::Ready(version)
            | Self::Installing(version) => Some(version),
        }
    }
}

pub struct Updates {
    source: Arc<dyn UpdateSource>,
    state: Entity<AppState>,
    prefs: Prefs,
    obstacle: Option<String>,
    status: Status,
    error: Option<String>,
    /// The step that is running, if any.
    task: Task<()>,
}

impl Updates {
    /// Checks at once, unless the user turned that off.
    pub fn new(
        source: Arc<dyn UpdateSource>,
        state: Entity<AppState>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_prefs(source, state, Prefs::load(), cx)
    }

    fn with_prefs(
        source: Arc<dyn UpdateSource>,
        state: Entity<AppState>,
        prefs: Prefs,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            obstacle: source.obstacle(),
            source,
            state,
            prefs,
            status: Status::Unknown,
            error: None,
            task: Task::ready(()),
        };
        if this.automatic() {
            // Being offline is no reason to bother someone who did not ask.
            this.start_check(false, cx);
        }
        this
    }

    pub fn obstacle(&self) -> Option<&str> {
        self.obstacle.as_deref()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the app checks each time it starts.
    pub fn automatic(&self) -> bool {
        self.prefs.automatic()
    }

    pub fn set_automatic(&mut self, automatic: bool, cx: &mut Context<Self>) {
        self.prefs.set_automatic(automatic);
        cx.notify();
    }

    /// The user asked, so a failure is shown.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.start_check(true, cx);
    }

    fn start_check(&mut self, show_error: bool, cx: &mut Context<Self>) {
        let idle = matches!(
            self.status,
            Status::Unknown | Status::UpToDate | Status::Available(_)
        );
        if self.obstacle.is_some() || !idle {
            return;
        }
        self.status = Status::Checking;
        self.error = None;
        cx.notify();
        let source = self.source.clone();
        let found = cx.background_spawn(async move { source.check() });
        self.task = cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                this.status = match found {
                    Ok(Some(version)) => Status::Available(version),
                    Ok(None) => Status::UpToDate,
                    Err(error) => {
                        this.error =
                            show_error.then(|| format!("Could not check for updates. {error}"));
                        Status::Unknown
                    }
                };
                cx.notify();
            })
            .ok();
        });
    }

    pub fn download(&mut self, cx: &mut Context<Self>) {
        let Status::Available(version) = &self.status else {
            return;
        };
        let version = version.clone();
        self.status = Status::Downloading(version.clone(), 0);
        self.error = None;
        cx.notify();
        let source = self.source.clone();
        self.task = cx.spawn(async move |this, cx| {
            let (progress, received) = async_channel::unbounded();
            let download = cx.background_spawn(async move {
                source.download(&|percent| {
                    progress.try_send(percent).ok();
                })
            });
            while let Ok(percent) = received.recv().await {
                let shown = this.update(cx, |this, cx| {
                    this.status = Status::Downloading(version.clone(), percent);
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let downloaded = download.await;
            this.update(cx, |this, cx| {
                this.status = match downloaded {
                    Ok(()) => Status::Ready(version),
                    Err(error) => {
                        this.error = Some(format!("Could not download the update. {error}"));
                        Status::Available(version)
                    }
                };
                cx.notify();
            })
            .ok();
        });
    }

    /// Installs the download and starts it. Refuses while something is being moved to the Trash,
    /// which quitting could interrupt, and keeps such a move from starting until it is done.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        let Status::Ready(version) = &self.status else {
            return;
        };
        let version = version.clone();
        self.error = None;
        cx.notify();
        if !self.state.update(cx, |state, _| state.begin_install()) {
            self.error =
                Some("An item is still being moved. Try again when that is done.".to_string());
            return;
        }
        self.status = Status::Installing(version.clone());
        let source = self.source.clone();
        let installed = cx.background_spawn(async move { source.install() });
        self.task = cx.spawn(async move |this, cx| {
            let installed = installed.await;
            this.update(cx, |this, cx| match installed {
                // This process is still the old version. Moves stay blocked until it has quit.
                Ok(()) => cx.restart(),
                Err(error) => {
                    this.state.update(cx, |state, _| state.end_install());
                    this.error = Some(format!("Could not install the update. {error}"));
                    this.status = Status::Ready(version);
                    cx.notify();
                }
            })
            .ok();
        });
    }
}
