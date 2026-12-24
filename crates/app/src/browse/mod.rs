//! Browse: a sortable table of the folder being viewed.

mod entries;
mod scan;
mod table;
#[cfg(test)]
mod tests;
mod view;

pub use view::BrowseView;
