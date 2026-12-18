//! Runtime listener status reported in the agent heartbeat.
//!
//! The data plane (root crate) owns the running listener set and writes here
//! through the small setter functions; the heartbeat task (this crate) reads
//! the values without depending on the data plane's internals.

use std::sync::LazyLock;
use std::sync::RwLock;

static STATE: LazyLock<RwLock<ListenerStatus>> =
    LazyLock::new(|| RwLock::new(ListenerStatus::default()));

#[derive(Debug, Clone, Default)]
pub struct ListenerStatus {
    /// sha256-16 generation of the listener set the process currently serves.
    pub generation: String,
    /// Non-empty while the last zero-downtime listener reconcile failed and
    /// the previous listeners are still serving.
    pub error: String,
}

/// Replaces the running listener generation (clears any previous error when
/// `error` is `None`).
pub fn set_generation(generation: impl Into<String>) {
    let mut state = STATE.write().unwrap_or_else(|e| e.into_inner());
    state.generation = generation.into();
    state.error.clear();
}

/// Records the latest listener reconcile error, or clears it with `None`.
pub fn set_error(error: Option<String>) {
    let mut state = STATE.write().unwrap_or_else(|e| e.into_inner());
    state.error = error.unwrap_or_default();
}

/// Sets both values atomically for the heartbeat.
pub fn set(generation: impl Into<String>, error: Option<String>) {
    let mut state = STATE.write().unwrap_or_else(|e| e.into_inner());
    state.generation = generation.into();
    state.error = error.unwrap_or_default();
}

pub fn generation() -> String {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .generation
        .clone()
}

pub fn error() -> String {
    STATE
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .error
        .clone()
}
