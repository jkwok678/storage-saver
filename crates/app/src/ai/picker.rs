//! Who answers the next question: the provider, model and effort.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Task};

use super::models::{DEFAULT_LABEL, EffortChoice, ModelChoice, model_choices};
use super::prefs::{ModelPick, Prefs};
use super::providers::{AiProviders, ProviderId};
use crate::backend::Backend;

enum Catalog {
    Loading(#[allow(dead_code, reason = "dropping it would cancel the request")] Task<()>),
    Loaded(Vec<ModelChoice>),
    Failed(String),
}

pub struct ModelPicker {
    backend: Arc<dyn Backend>,
    providers: Entity<AiProviders>,
    prefs: Entity<Prefs>,
    provider: ProviderId,
    /// A signed-in provider was looked for. Done once: a later check must not override the user.
    started: bool,
    catalogs: HashMap<ProviderId, Catalog>,
    /// The provider, and whether it was signed in, when its models were last asked for.
    asked: Option<(ProviderId, bool)>,
    _providers_changed: Subscription,
}

impl ModelPicker {
    pub fn new(
        backend: Arc<dyn Backend>,
        providers: Entity<AiProviders>,
        prefs: Entity<Prefs>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            backend,
            prefs,
            provider: ProviderId::Claude,
            started: false,
            catalogs: HashMap::new(),
            asked: None,
            _providers_changed: cx.observe(&providers, |this, _, cx| this.providers_changed(cx)),
            providers,
        };
        this.providers_changed(cx);
        this
    }

    fn providers_changed(&mut self, cx: &mut Context<Self>) {
        let providers = self.providers.read(cx);
        if !self.started && !providers.checking() {
            self.started = true;
            if !providers.connected(self.provider) {
                let connected = ProviderId::ALL
                    .into_iter()
                    .find(|id| providers.connected(*id));
                self.provider = connected.unwrap_or(self.provider);
            }
        }
        self.list_models(cx);
        cx.notify();
    }

    pub fn provider(&self) -> ProviderId {
        self.provider
    }

    pub fn set_provider(&mut self, provider: ProviderId, cx: &mut Context<Self>) {
        self.provider = provider;
        self.list_models(cx);
        cx.notify();
    }

    /// Cursor's models depend on the account, so they are listed once signed in. A failure is
    /// tried again on a later visit, for example after signing in.
    fn list_models(&mut self, cx: &mut Context<Self>) {
        let id = self.provider;
        let connected = self.providers.read(cx).connected(id);
        if self.asked.replace((id, connected)) == Some((id, connected))
            || !connected
            || matches!(
                self.catalogs.get(&id),
                Some(Catalog::Loading(_) | Catalog::Loaded(_))
            )
        {
            return;
        }
        let backend = self.backend.clone();
        let models = cx.background_spawn(async move { backend.ai_models(id.id()) });
        let task = cx.spawn(async move |this, cx| {
            let catalog = match models.await {
                Ok(models) => Catalog::Loaded(model_choices(id, &models)),
                Err(error) => Catalog::Failed(error),
            };
            this.update(cx, |this, cx| {
                this.catalogs.insert(id, catalog);
                cx.notify();
            })
            .ok();
        });
        self.catalogs.insert(id, Catalog::Loading(task));
    }

    /// Empty until the provider's models are listed.
    pub fn models(&self) -> &[ModelChoice] {
        match self.catalogs.get(&self.provider) {
            Some(Catalog::Loaded(models)) => models,
            _ => &[],
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self.catalogs.get(&self.provider) {
            Some(Catalog::Failed(error)) => Some(error),
            _ => None,
        }
    }

    /// Shown while there are no models to pick from.
    pub fn placeholder(&self, cx: &App) -> &'static str {
        if self.error().is_some() {
            "Could not list models"
        } else if self.providers.read(cx).connected(self.provider) {
            "Loading…"
        } else {
            DEFAULT_LABEL
        }
    }

    fn pick(&self, cx: &App) -> ModelPick {
        self.prefs.read(cx).pick(self.provider)
    }

    pub fn model(&self, cx: &App) -> Option<&ModelChoice> {
        let (models, pick) = (self.models(), self.pick(cx));
        models
            .iter()
            .find(|model| Some(&model.key) == pick.model.as_ref())
            .or(models.first())
    }

    pub fn effort(&self, cx: &App) -> Option<&EffortChoice> {
        Some(self.model(cx)?.effort(self.pick(cx).effort.as_deref()))
    }

    pub fn pick_model(&mut self, key: String, cx: &mut Context<Self>) {
        let effort = self.pick(cx).effort;
        self.save(
            ModelPick {
                model: Some(key),
                effort,
            },
            cx,
        );
    }

    pub fn pick_effort(&mut self, label: String, cx: &mut Context<Self>) {
        let model = self.pick(cx).model;
        self.save(
            ModelPick {
                model,
                effort: Some(label),
            },
            cx,
        );
    }

    fn save(&mut self, pick: ModelPick, cx: &mut Context<Self>) {
        let provider = self.provider;
        self.prefs
            .update(cx, |prefs, _| prefs.set_pick(provider, pick));
        cx.notify();
    }

    /// Names the model and effort of a reply, leaving out the CLI's defaults.
    pub fn reply_label(&self, cx: &App) -> Option<String> {
        let labels: Vec<_> = [
            self.model(cx).map(|model| model.label.as_str()),
            self.effort(cx).map(|effort| effort.label),
        ]
        .into_iter()
        .flatten()
        .filter(|label| !label.is_empty() && *label != DEFAULT_LABEL)
        .collect();
        (!labels.is_empty()).then(|| labels.join(" · "))
    }
}
