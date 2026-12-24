//! The accounts the advisor can use, and signing in and out of them.

use std::sync::Arc;

use gpui_kit::{AppContext as _, Context, IntoElement, Styled as _, Task, div, px, rgb};
use storage_saver_core::ai::AiProviderStatus;

use crate::backend::Backend;
use crate::theme::GREY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProviderId {
    Claude,
    Cursor,
}

impl ProviderId {
    pub const ALL: [Self; 2] = [Self::Claude, Self::Cursor];

    /// The name the core knows it by.
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Cursor => "cursor",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Cursor => "Cursor",
        }
    }
}

/// Sign-in state of the AI CLIs, shared by the panel and Settings.
pub struct AiProviders {
    backend: Arc<dyn Backend>,
    /// `None` until the first check comes back.
    statuses: Option<Vec<AiProviderStatus>>,
    /// Being signed in or out.
    busy: Option<ProviderId>,
    error: Option<String>,
    check: Option<Task<()>>,
    change: Option<Task<()>>,
}

impl AiProviders {
    /// Reads nothing until the panel or Settings asks.
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            statuses: None,
            busy: None,
            error: None,
            check: None,
            change: None,
        }
    }

    /// Checks the CLIs unless that was already asked for.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        if self.statuses.is_none() && self.check.is_none() {
            self.refresh(cx);
        }
    }

    /// Accounts may have changed in the terminal since the last look.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // Signing in or out reports the new status itself, which a check could overwrite.
        if self.busy.is_some() {
            return;
        }
        self.error = None;
        cx.notify();
        let backend = self.backend.clone();
        let statuses = cx.background_spawn(async move { backend.ai_providers_status() });
        self.check = Some(cx.spawn(async move |this, cx| {
            let statuses = statuses.await;
            this.update(cx, |this, cx| {
                this.statuses = Some(statuses);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Waits for the user to finish signing in.
    pub fn connect(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        self.change(id, |backend, id| backend.connect_ai_provider(id), cx);
    }

    pub fn disconnect(&mut self, id: ProviderId, cx: &mut Context<Self>) {
        self.change(id, |backend, id| backend.disconnect_ai_provider(id), cx);
    }

    fn change(
        &mut self,
        id: ProviderId,
        call: fn(&dyn Backend, &str) -> Result<AiProviderStatus, String>,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(id);
        self.error = None;
        // Its answer would be from before this change.
        self.check = None;
        cx.notify();
        let backend = self.backend.clone();
        let changed = cx.background_spawn(async move { call(&*backend, id.id()) });
        self.change = Some(cx.spawn(async move |this, cx| {
            let changed = changed.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match changed {
                    Ok(status) => this.replace(status),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn replace(&mut self, status: AiProviderStatus) {
        let statuses = self.statuses.get_or_insert_default();
        match statuses.iter_mut().find(|known| known.id == status.id) {
            Some(known) => *known = status,
            None => statuses.push(status),
        }
    }

    /// True until the first check comes back.
    pub fn checking(&self) -> bool {
        self.statuses.is_none()
    }

    pub fn busy(&self) -> Option<ProviderId> {
        self.busy
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn status(&self, id: ProviderId) -> Option<&AiProviderStatus> {
        self.statuses
            .as_ref()?
            .iter()
            .find(|status| status.id == id.id())
    }

    pub fn connected(&self, id: ProviderId) -> bool {
        self.status(id).is_some_and(|status| status.connected)
    }

    /// Whether the CLI is there. Unknown, so false, while checking.
    pub fn installed(&self, id: ProviderId) -> bool {
        match self.status(id) {
            Some(status) => status.installed,
            None => !self.checking(),
        }
    }

    /// Installed but signed out.
    pub fn can_connect(&self, id: ProviderId) -> bool {
        !self.connected(id) && self.installed(id)
    }

    pub fn status_text(&self, id: ProviderId) -> String {
        if self.checking() {
            return "Checking connection…".into();
        }
        if self.connected(id) {
            let told = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
            return self
                .status(id)
                .and_then(|status| told(&status.account).or_else(|| told(&status.detail)))
                .unwrap_or_else(|| "Connected".into());
        }
        if self.installed(id) {
            return "Not signed in".into();
        }
        format!("{} CLI not found", id.name())
    }

    /// Repeats `status_text` as a colour.
    pub fn status_dot(&self, id: ProviderId) -> impl IntoElement + use<> {
        let color = if self.connected(id) {
            0x34c759
        } else if self.installed(id) || self.checking() {
            0xff9500
        } else {
            GREY
        };
        div()
            .flex_none()
            .size(px(7.0))
            .rounded_full()
            .bg(rgb(color))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Entity, TestAppContext};

    use super::*;
    use crate::ai::tests::provider;
    use crate::test_support::FakeBackend;

    fn open(statuses: Vec<AiProviderStatus>, cx: &mut TestAppContext) -> Entity<AiProviders> {
        let backend = Arc::new(FakeBackend {
            providers: statuses,
            ..Default::default()
        });
        cx.new(|_| AiProviders::new(backend))
    }

    fn text(id: ProviderId, providers: &Entity<AiProviders>, cx: &TestAppContext) -> String {
        providers.read_with(cx, |providers, _| providers.status_text(id))
    }

    #[gpui_kit::test]
    fn each_sign_in_state_is_described(cx: &mut TestAppContext) {
        let providers = open(
            vec![provider("claude", true), provider("cursor", false)],
            cx,
        );
        assert_eq!(
            text(ProviderId::Claude, &providers, cx),
            "Checking connection…"
        );
        providers.update(cx, |providers, cx| {
            assert!(!providers.can_connect(ProviderId::Cursor));
            providers.load(cx);
        });
        cx.run_until_parked();
        assert_eq!(text(ProviderId::Claude, &providers, cx), "me@example.com");
        assert_eq!(text(ProviderId::Cursor, &providers, cx), "Not signed in");

        providers.update(cx, |providers, _| {
            providers.replace(AiProviderStatus {
                account: None,
                detail: Some("Pro plan".into()),
                ..provider("claude", true)
            });
            assert_eq!(providers.status_text(ProviderId::Claude), "Pro plan");
            providers.replace(AiProviderStatus {
                account: Some(String::new()),
                ..provider("claude", true)
            });
            assert_eq!(providers.status_text(ProviderId::Claude), "Connected");
            providers.replace(AiProviderStatus {
                installed: false,
                ..provider("cursor", false)
            });
            assert_eq!(
                providers.status_text(ProviderId::Cursor),
                "Cursor CLI not found"
            );
            assert!(!providers.can_connect(ProviderId::Cursor));
        });
    }

    #[gpui_kit::test]
    fn signing_in_locks_until_it_is_done(cx: &mut TestAppContext) {
        let providers = open(
            vec![provider("claude", true), provider("cursor", false)],
            cx,
        );
        providers.update(cx, |providers, cx| providers.load(cx));
        cx.run_until_parked();
        providers.update(cx, |providers, cx| {
            providers.connect(ProviderId::Cursor, cx);
            // Neither of these may start while the first is running.
            providers.disconnect(ProviderId::Claude, cx);
            providers.refresh(cx);
            assert_eq!(providers.busy(), Some(ProviderId::Cursor));
        });
        cx.run_until_parked();
        providers.read_with(cx, |providers, _| {
            assert_eq!(providers.busy(), None);
            assert!(providers.connected(ProviderId::Cursor));
            assert!(providers.connected(ProviderId::Claude));
        });

        providers.update(cx, |providers, cx| {
            providers.disconnect(ProviderId::Claude, cx)
        });
        cx.run_until_parked();
        providers.read_with(cx, |providers, _| {
            assert!(!providers.connected(ProviderId::Claude));
        });
    }

    #[gpui_kit::test]
    fn a_failed_sign_in_is_shown_until_the_next_look(cx: &mut TestAppContext) {
        let providers = open(vec![], cx);
        providers.update(cx, |providers, cx| {
            providers.connect(ProviderId::Claude, cx)
        });
        cx.run_until_parked();
        providers.update(cx, |providers, cx| {
            assert_eq!(providers.error(), Some("No such provider"));
            assert_eq!(providers.busy(), None);
            providers.refresh(cx);
            assert_eq!(providers.error(), None);
        });
    }
}
