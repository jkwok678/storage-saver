//! Disk Map: a sunburst of nested folders, with free space on a volume's own ring.

mod chart;
mod geometry;
mod layout;
mod scan;
#[cfg(test)]
mod tests;
mod view;

pub use scan::CoreBackend;
pub use view::DiskMapView;
