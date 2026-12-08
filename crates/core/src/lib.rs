//! Backpack's backup engine.
//!
//! This crate holds everything that is not the desktop shell, so it can be
//! tested without a window, a tray or a real Google account. In Phase 2 it
//! only defines the status contract shared with the interface; the engine
//! modules arrive in Phases 3 and 4 (see `docs/ARCHITECTURE.md`).

pub mod status;
