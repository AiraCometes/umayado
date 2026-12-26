#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::protocol::{HostCommand, WorkerEvent, decode_frame, encode_frame};

fuzz_target!(|data: &[u8]| {
    if let Ok((message, used)) = decode_frame::<WorkerEvent>(data) {
        assert!(used <= data.len());
        if let Ok(encoded) = encode_frame(&message) {
            assert_eq!(
                decode_frame::<WorkerEvent>(&encoded),
                Ok((message, encoded.len()))
            );
        }
    }
    if let Ok((message, used)) = decode_frame::<HostCommand>(data) {
        assert!(used <= data.len());
        if let Ok(encoded) = encode_frame(&message) {
            assert_eq!(
                decode_frame::<HostCommand>(&encoded),
                Ok((message, encoded.len()))
            );
        }
    }
});
