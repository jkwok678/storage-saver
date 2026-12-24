//! One listing of a folder, read as it happens.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_channel::Receiver;
use gpui_kit::{AsyncApp, Global, Task};
use storage_saver_core::scan::ScanEvent;

use crate::backend::Backend;

/// Number of the scan that started last. The core stops whichever that is, and GPUI may drop a
/// replaced task after its replacement has started, so only that one may be stopped.
#[derive(Clone, Default)]
struct Latest(Arc<AtomicU64>);

impl Global for Latest {}

/// Dropping it before the walk has ended stops the walk.
pub struct FolderScan {
    backend: Arc<dyn Backend>,
    events: Receiver<ScanEvent>,
    walk: Task<Result<(), String>>,
    ended: bool,
    latest: Latest,
    number: u64,
}

impl FolderScan {
    pub fn start(backend: Arc<dyn Backend>, path: String, refresh: bool, cx: &AsyncApp) -> Self {
        let latest = cx.update(|cx| cx.default_global::<Latest>().clone());
        let number = latest.0.fetch_add(1, Ordering::AcqRel) + 1;
        let (tx, events) = async_channel::unbounded();
        let walk = cx.background_executor().spawn({
            let (backend, latest) = (backend.clone(), latest.clone());
            async move {
                // Starting now would cancel whichever scan replaced this one.
                if tx.is_closed() || latest.0.load(Ordering::Acquire) != number {
                    return Ok(());
                }
                backend.scan_directory(&path, refresh, &mut |event| tx.try_send(event).is_ok())
            }
        });
        Self {
            backend,
            events,
            walk,
            ended: false,
            latest,
            number,
        }
    }

    /// Everything that has happened since the last call. `None` once the walk has ended.
    pub async fn next(&self) -> Option<Vec<ScanEvent>> {
        let mut events = vec![self.events.recv().await.ok()?];
        events.extend(std::iter::from_fn(|| self.events.try_recv().ok()));
        Some(events)
    }

    /// How the walk ended.
    pub async fn finish(mut self) -> Result<(), String> {
        let result = (&mut self.walk).await;
        self.ended = true;
        result
    }
}

impl Drop for FolderScan {
    fn drop(&mut self) {
        self.events.close();
        if !self.ended && self.latest.0.load(Ordering::Acquire) == self.number {
            // The walk would otherwise only notice when its next folder is measured.
            self.backend.stop_scan();
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;
    use crate::test_support::{FakeBackend, native};

    fn setup(cx: &TestAppContext) -> (Arc<FakeBackend>, impl Fn(&str) -> FolderScan + use<>) {
        let backend = Arc::new(FakeBackend::with_listings(vec![("/a", vec![])]));
        let cx = cx.to_async();
        (backend.clone(), move |path| {
            FolderScan::start(backend.clone(), native(path), false, &cx)
        })
    }

    #[gpui_kit::test]
    fn dropping_a_scan_stops_it_unless_it_was_replaced(cx: &mut TestAppContext) {
        let (backend, start) = setup(cx);
        let stops = || backend.scan_stops.load(Ordering::Relaxed);
        let first = start("/a");
        let second = start("/a");
        drop(first);
        assert_eq!(stops(), 0);
        drop(second);
        assert_eq!(stops(), 1);
    }

    #[gpui_kit::test]
    fn a_replaced_scan_never_begins(cx: &mut TestAppContext) {
        let (backend, start) = setup(cx);
        let _scans = [start("/old"), start("/a")];
        cx.run_until_parked();
        assert_eq!(backend.take_scans(), [(native("/a"), false)]);
    }

    #[gpui_kit::test]
    async fn a_scan_that_ended_is_not_stopped(cx: &mut TestAppContext) {
        let (backend, start) = setup(cx);
        let scan = start("/a");
        while scan.next().await.is_some() {}
        assert_eq!(scan.finish().await, Ok(()));
        assert_eq!(
            start("/missing").finish().await,
            Err("No such folder".into())
        );
        assert_eq!(backend.scan_stops.load(Ordering::Relaxed), 0);
    }
}
