//! Lists the folder, then fills in sizes as they are measured.

use std::time::Duration;

use gpui_kit::{AppContext as _, Context, Task};
use storage_saver_core::scan::ScanEvent;

use super::entries::SortKey;
use super::view::BrowseView;

/// How long to gather sizes before showing them, and sorting again if they decide the order.
pub const BATCH: Duration = Duration::from_millis(100);

pub struct FolderScan {
    pub running: bool,
    /// The rows are from this scan, not from the one before it.
    pub listed: bool,
    pub error: Option<String>,
    /// Dropping it closes the event channel, which stops the walk behind it.
    task: Task<()>,
}

impl FolderScan {
    pub fn idle() -> Self {
        Self {
            running: false,
            listed: false,
            error: None,
            task: Task::ready(()),
        }
    }
}

impl BrowseView {
    /// Scan the current folder, replacing any scan still running. Rows already shown stay until
    /// the new listing arrives.
    pub(super) fn load(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let (backend, path) = (state.backend(), state.path().to_string());
        self.scan = FolderScan {
            running: true,
            ..FolderScan::idle()
        };
        self.show_message(cx);
        self.scan.task = cx.spawn(async move |this, cx| {
            let (tx, rx) = async_channel::unbounded();
            let walk = cx.background_spawn(async move {
                backend.scan_directory(&path, refresh, &mut |event| tx.try_send(event).is_ok())
            });
            while let Ok(event) = rx.recv().await {
                let mut events = vec![event];
                events.extend(std::iter::from_fn(|| rx.try_recv().ok()));
                let measuring = matches!(events.last(), Some(ScanEvent::Sized { .. }));
                if this.update(cx, |this, cx| this.apply(events, cx)).is_err() {
                    return;
                }
                if measuring {
                    cx.background_executor().timer(BATCH).await;
                }
            }
            let result = walk.await;
            this.update(cx, |this, cx| {
                this.scan.running = false;
                this.scan.error = result.err();
                if !this.scan.listed {
                    // What was there cannot be read any more.
                    this.table.update(cx, |table, cx| {
                        table.delegate_mut().list(Vec::new());
                        table.refresh(cx);
                    });
                }
                this.show_message(cx);
            })
            .ok();
        });
    }

    pub(super) fn apply(&mut self, events: Vec<ScanEvent>, cx: &mut Context<Self>) {
        self.table.update(cx, |table, cx| {
            let rows = table.delegate_mut();
            let mut moved = false;
            for event in events {
                match event {
                    ScanEvent::Started { entries } => {
                        rows.list(entries);
                        self.scan.listed = true;
                        moved = true;
                    }
                    ScanEvent::Sized { path, bytes, error } => {
                        rows.measured(&path, bytes, error);
                        moved |= rows.sort.key == SortKey::Size;
                    }
                    ScanEvent::Done => {}
                }
            }
            if moved {
                rows.sort_rows();
                table.refresh(cx);
            }
            cx.notify();
        });
        cx.notify();
    }
}
