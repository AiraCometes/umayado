#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::review::ReviewStore;

const HEX: &[u8; 16] = b"0123456789abcdef";

fn checksum_hex(body: &str) -> String {
    let mut low: u64 = 0xcbf2_9ce4_8422_2325;
    let mut high: u64 = 0x8422_2325_cbf2_9ce4;
    for byte in body.bytes() {
        low ^= u64::from(byte);
        low = low.wrapping_mul(0x0000_0100_0000_01b3);
        high ^= u64::from(byte).rotate_left(1);
        high = high.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut out = String::with_capacity(32);
    for value in [low, high] {
        for shift in (0..16).rev() {
            out.push(HEX[((value >> (shift * 4)) & 0x0f) as usize] as char);
        }
    }
    out
}

fn check_roundtrip(text: &str) {
    let Ok(decoded) = ReviewStore::decode(text) else {
        return;
    };
    let encoded = decoded.store.encode();
    let again = ReviewStore::decode(&encoded);
    assert!(again.is_ok(), "encoded review did not decode");
    if let Ok(again) = again {
        assert_eq!(again.damaged_lines, 0);
        assert!(!again.count_damaged);
        assert_eq!(again.store, decoded.store);
    }
}

fn synthesized_review(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(data);
    let mut out = String::from("version=1\n");
    for line in text.lines() {
        if line.is_empty() || line == "version=1" {
            continue;
        }
        let body = line.rsplit_once("|crc=").map_or(line, |(body, _)| body);
        out.push_str(body);
        out.push_str("|crc=");
        out.push_str(&checksum_hex(body));
        out.push('\n');
    }
    out
}

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        check_roundtrip(text);
    }
    let synthesized = synthesized_review(data);
    let decoded = ReviewStore::decode(&synthesized);
    assert!(decoded.is_ok(), "synthesized review must decode");
    check_roundtrip(&synthesized);
});
