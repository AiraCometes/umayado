//! Offline Japanese transcription of long recordings on the CPU.

pub mod app;
pub mod core;
pub mod decode;
pub mod engine;
pub mod pipeline;
pub mod refuse;

/// The transcript format: one utterance per line, LF.
pub const LINE_END: &str = "\n";
