//! Offline Japanese transcription of long recordings on the CPU.

pub use umayado_core as core;
pub use umayado_decode as decode;
pub use umayado_engine as engine;
pub use umayado_models as models;

pub mod app;
pub mod pipeline;
pub mod reading;
pub mod refuse;
mod resume;
mod speakers;
pub mod supervisor;
pub mod worker;

pub use app::local_time;
pub use reading::{Damaged, EndingSummary, ReadError, Recognised, read_recognition};
