//! Largest Files: the biggest files on the volume being viewed.

mod scan;
#[cfg(test)]
mod tests;
mod view;

pub use view::LargestFilesView;
