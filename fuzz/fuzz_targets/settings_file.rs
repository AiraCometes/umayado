#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::settings::Settings;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let settings = Settings::decode(text);
    assert_eq!(Settings::decode(&settings.encode()), settings);
});
