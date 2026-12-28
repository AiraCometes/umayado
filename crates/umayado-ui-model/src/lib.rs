//! What umayado's desktop UI shows and decides, without a window, a clock, a
//! process or a file. The GUI shell and the worker supervisor feed it events
//! and carry out what it returns.

#![forbid(unsafe_code)]

pub mod edit;
pub mod eta;
pub mod jobs;
pub mod layout;
pub mod listen;
pub mod live;
pub mod projection;
pub mod protocol;
pub mod review;
pub mod session;
pub mod settings;
pub mod setup;
pub mod shelf;
pub mod shortcuts;
pub mod shown;
pub mod theme;
pub mod vocabulary;

/// Miri's isolation refuses proptest's on-disk failure file.
#[cfg(test)]
fn test_config() -> proptest::test_runner::Config {
    proptest::test_runner::Config {
        cases: if cfg!(miri) { 2 } else { 256 },
        failure_persistence: None,
        ..Default::default()
    }
}
