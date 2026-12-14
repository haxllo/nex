//! Full-pass thresholds, cancellation, and the generation-checked finish timeout
//! are shared. A GPUI build has no page, controller, or fallback for this window.

#[cfg(not(feature = "gpui-panel"))]
mod legacy;
#[cfg(not(feature = "gpui-panel"))]
pub(crate) use legacy::ProgressWindow;

#[cfg(feature = "gpui-panel")]
mod native;
#[cfg(feature = "gpui-panel")]
pub(crate) use native::{ProgressWindow, install};
