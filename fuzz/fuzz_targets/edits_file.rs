#![no_main]

use libfuzzer_sys::fuzz_target;
use umayado_ui_model::edit::{EditHistory, EditsDecode};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let _ = EditHistory::decode_lenient(text);
    if let Ok(history) = EditHistory::decode_strict(text) {
        let encoded = history.encode();
        assert_eq!(EditHistory::decode_strict(&encoded), Ok(history.clone()));
        assert!(matches!(
            EditHistory::decode_lenient(&encoded),
            Ok(EditsDecode {
                history: decoded,
                damaged_lines: 0,
                cursor_damaged: false,
            }) if decoded == history
        ));
    }
});
