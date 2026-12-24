use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::TestAppContext;

use super::*;
use crate::test_support::FakeBackend;

/// Offers `version`. Every step fails with `error` while it is set.
#[derive(Default)]
pub struct FakeUpdates {
    pub obstacle: Option<String>,
    pub version: Option<String>,
    pub error: Mutex<Option<String>>,
    pub installs: AtomicUsize,
}

impl FakeUpdates {
    pub fn offering(version: &str) -> Self {
        Self {
            version: Some(version.into()),
            ..Self::default()
        }
    }

    pub fn fail(&self, error: Option<&str>) {
        *self.error.lock().unwrap() = error.map(Into::into);
    }

    fn result<T>(&self, value: T) -> Result<T, String> {
        self.error.lock().unwrap().clone().map_or(Ok(value), Err)
    }
}

impl UpdateSource for FakeUpdates {
    fn obstacle(&self) -> Option<String> {
        self.obstacle.clone()
    }

    fn check(&self) -> Result<Option<String>, String> {
        self.result(self.version.clone())
    }

    fn download(&self, on_progress: &dyn Fn(u8)) -> Result<(), String> {
        on_progress(40);
        self.result(())
    }

    fn install(&self) -> Result<(), String> {
        self.installs.fetch_add(1, Ordering::Relaxed);
        self.result(())
    }
}

fn open(
    source: &Arc<FakeUpdates>,
    automatic: bool,
    cx: &mut TestAppContext,
) -> (Entity<Updates>, Entity<AppState>) {
    let state = cx.new(|cx| AppState::new(Arc::new(FakeBackend::default()), "/".into(), cx));
    let mut prefs = Prefs::load();
    prefs.set_automatic(automatic);
    let updates = cx.new(|cx| Updates::with_prefs(source.clone(), state.clone(), prefs, cx));
    cx.run_until_parked();
    (updates, state)
}

fn status(updates: &Entity<Updates>, cx: &TestAppContext) -> Status {
    updates.read_with(cx, |updates, _| updates.status().clone())
}

fn error(updates: &Entity<Updates>, cx: &TestAppContext) -> Option<String> {
    updates.read_with(cx, |updates, _| updates.error().map(Into::into))
}

/// Runs one step to its end.
fn run(
    updates: &Entity<Updates>,
    cx: &mut TestAppContext,
    step: fn(&mut Updates, &mut Context<Updates>),
) -> Status {
    updates.update(cx, step);
    cx.run_until_parked();
    status(updates, cx)
}

#[gpui_kit::test]
fn looks_for_updates_at_the_start_unless_turned_off(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates::offering("9.0.0"));
    let (updates, _) = open(&source, true, cx);
    assert_eq!(status(&updates, cx), Status::Available("9.0.0".into()));

    let (updates, _) = open(&source, false, cx);
    assert_eq!(status(&updates, cx), Status::Unknown);
}

#[gpui_kit::test]
fn only_a_check_that_was_asked_for_shows_its_failure(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates::default());
    source.fail(Some("Offline"));
    let (updates, _) = open(&source, true, cx);
    assert_eq!(status(&updates, cx), Status::Unknown);
    assert_eq!(error(&updates, cx), None);

    assert_eq!(run(&updates, cx, Updates::check), Status::Unknown);
    assert!(error(&updates, cx).unwrap().ends_with("Offline"));

    source.fail(None);
    assert_eq!(run(&updates, cx, Updates::check), Status::UpToDate);
    assert_eq!(error(&updates, cx), None);
}

#[gpui_kit::test]
fn a_copy_that_cannot_update_never_checks(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates {
        obstacle: Some("Not installed".into()),
        ..FakeUpdates::offering("9.0.0")
    });
    let (updates, _) = open(&source, true, cx);
    assert_eq!(run(&updates, cx, Updates::check), Status::Unknown);
}

#[gpui_kit::test]
fn an_update_is_downloaded_then_installed_then_started(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates::offering("9.0.0"));
    let (updates, state) = open(&source, true, cx);
    let restarts = Arc::new(AtomicUsize::new(0));
    let _watch = cx.update(|cx| {
        let restarts = restarts.clone();
        cx.on_app_restart(move |_| {
            restarts.fetch_add(1, Ordering::Relaxed);
        })
    });

    // Nothing to install yet.
    run(&updates, cx, Updates::install);
    assert_eq!(source.installs.load(Ordering::Relaxed), 0);

    assert_eq!(
        run(&updates, cx, Updates::download),
        Status::Ready("9.0.0".into())
    );
    assert_eq!(restarts.load(Ordering::Relaxed), 0);
    run(&updates, cx, Updates::install);
    assert_eq!(source.installs.load(Ordering::Relaxed), 1);
    assert_eq!(restarts.load(Ordering::Relaxed), 1);
    // Nothing may be moved by the version that is about to quit.
    assert!(state.read_with(cx, |state, _| state.begin_move().is_none()));
}

#[gpui_kit::test]
fn a_failed_step_can_be_tried_again(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates::offering("9.0.0"));
    let (updates, state) = open(&source, true, cx);

    source.fail(Some("Bad signature"));
    assert_eq!(
        run(&updates, cx, Updates::download),
        Status::Available("9.0.0".into())
    );
    assert!(error(&updates, cx).unwrap().ends_with("Bad signature"));

    source.fail(None);
    run(&updates, cx, Updates::download);
    assert_eq!(error(&updates, cx), None);

    source.fail(Some("Disk full"));
    assert_eq!(
        run(&updates, cx, Updates::install),
        Status::Ready("9.0.0".into())
    );
    assert!(error(&updates, cx).unwrap().ends_with("Disk full"));
    assert!(state.read_with(cx, |state, _| state.begin_move().is_some()));
}

#[gpui_kit::test]
fn waits_for_a_move_to_the_trash(cx: &mut TestAppContext) {
    let source = Arc::new(FakeUpdates::offering("9.0.0"));
    let (updates, state) = open(&source, true, cx);
    run(&updates, cx, Updates::download);

    let moving = state.read_with(cx, |state, _| state.begin_move());
    assert!(moving.is_some());
    assert_eq!(
        run(&updates, cx, Updates::install),
        Status::Ready("9.0.0".into())
    );
    assert!(error(&updates, cx).is_some());
    assert_eq!(source.installs.load(Ordering::Relaxed), 0);

    drop(moving);
    run(&updates, cx, Updates::install);
    assert_eq!(source.installs.load(Ordering::Relaxed), 1);
}
