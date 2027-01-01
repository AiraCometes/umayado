#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = umayado_net::parse_github_release_json(data);
    if let Ok(keys) = umayado_net::embedded_trusted_keys() {
        let _ = keys.verify(data, b"");
        let _ = keys.verify(b"", data);
    }
    if let Ok(text) = std::str::from_utf8(data) {
        let _ = umayado_net::parse_sha256sums(text);
        let _ = umayado_net::Version::parse(text);
    }
});
