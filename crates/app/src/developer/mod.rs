//! The Developer view: temp files, project artifacts, package caches, AI tools, and Docker.

mod prefs;
mod scan;
mod view;

#[cfg(test)]
mod tests;

pub use view::{DeveloperEvent, DeveloperView};
