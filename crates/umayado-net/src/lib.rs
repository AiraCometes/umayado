//! The only network boundary in umayado: downloading pinned model files.

#![forbid(unsafe_code)]

pub mod catalog;
mod install;
pub mod transport;

pub use catalog::{CatalogModel, ModelTask, PINNED_MODELS};
pub use install::{
    DownloadError, DownloadedModel, InstallOutcome, ModelState, fetch_model, fetch_model_with,
    model_state,
};
pub use transport::{TransportConfig, download_to_part};
