//! Browse: a sortable table of the folder being viewed.

use gpui_kit::{Context, Entity, Window, div, prelude::*};

use crate::state::AppState;

pub struct BrowseView {
    _state: Entity<AppState>,
}

impl BrowseView {
    pub fn new(state: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { _state: state }
    }
}

impl Render for BrowseView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
