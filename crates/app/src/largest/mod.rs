//! Largest Files: the biggest files on the volume being viewed.

use gpui_kit::{Context, Entity, Window, div, prelude::*};

use crate::state::AppState;

pub struct LargestFilesView {
    _state: Entity<AppState>,
}

impl LargestFilesView {
    pub fn new(state: Entity<AppState>, _: &mut Window, _: &mut Context<Self>) -> Self {
        Self { _state: state }
    }
}

impl Render for LargestFilesView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
