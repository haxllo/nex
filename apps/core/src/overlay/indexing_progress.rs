//! Full-pass thresholds, cancellation, and the generation-checked finish timeout
//! are shared with the indexing worker. The progress window is native.

#[cfg(feature = "gpui-panel")]
mod native;
#[cfg(feature = "gpui-panel")]
pub(crate) use native::{ProgressWindow, install};
