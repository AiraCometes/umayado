#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = umayado_net::parse_latest_json(data);
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = umayado_net::parse_sha256sums(text);
        let _ = umayado_net::Version::parse(text);
    }
});
