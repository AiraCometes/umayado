#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::session::Session;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(session) = Session::decode(text) {
        assert_eq!(Session::decode(&session.encode()), Ok(session));
    }
});
