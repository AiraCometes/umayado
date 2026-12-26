#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::session::{decode_queue, encode_queue};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(order) = decode_queue(text) {
        assert_eq!(decode_queue(&encode_queue(&order)), Ok(order));
    }
});
