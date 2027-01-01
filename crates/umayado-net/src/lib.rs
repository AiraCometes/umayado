//! The only network boundary in umayado: downloading pinned model files.

#![forbid(unsafe_code)]

pub mod catalog;
mod install;
pub mod signing;
pub mod transport;
pub mod update;

pub use catalog::{CatalogModel, ModelTask, PINNED_MODELS};
pub use install::{
    DownloadError, DownloadedModel, InstallOutcome, ModelState, fetch_model, fetch_model_with,
    model_state,
};
pub use signing::{
    RELEASE_SIGNATURE_NAMESPACE, SIGNING_PUBLIC_KEYS, TrustedKeys, embedded_trusted_keys,
    parse_trusted_keys,
};
pub use transport::{TransportConfig, download_to_part, fetch_small};
pub use update::{
    AvailableUpdate, ChecksumEntry, RELEASE_API_URL, RELEASE_ASSET_NAME, RELEASE_DOWNLOAD_BASE_URL,
    ReleaseManifest, SHA256SUMS_NAME, SHA256SUMS_SIG_NAME, UpdateError, UpdateStatus, Version,
    check_for_update, check_production_update, parse_github_release_json, parse_sha256sums,
    sha256_hex, verified_update_from_bytes,
};
