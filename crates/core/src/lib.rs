//! Everything the app does apart from drawing it.
//!
//! Calls that touch the disk or run a CLI block until they finish, so call them off the UI
//! thread. Long ones report progress through a callback, on whichever thread produced it.

pub mod ai;
pub mod dev;
mod platform;
pub mod scan;
