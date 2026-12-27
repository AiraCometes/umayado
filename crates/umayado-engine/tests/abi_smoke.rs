//! Model-free ABI check against a real `speech.dll`.

use std::path::Path;

use umayado_engine::{API_MAJOR, API_MINOR_MIN, Engine};

fn non_empty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

#[test]
fn loads_dll_and_reports_expected_version() -> Result<(), String> {
    let require = non_empty_var("UMAYADO_REQUIRE_DLL").is_some_and(|value| value.trim() != "0");
    let Some(dll) = non_empty_var("UMAYADO_DLL") else {
        assert!(
            !require,
            "UMAYADO_DLL is required when UMAYADO_REQUIRE_DLL is set"
        );
        return Ok(());
    };
    let engine = Engine::load_from(Path::new(&dll))
        .map_err(|error| format!("speech.dll at {dll} failed to load: {error}"))?;
    let version = engine.version();
    assert_eq!(
        version.api_major(),
        API_MAJOR,
        "speech.dll at {dll} reports {version}"
    );
    assert!(
        version.api_minor() >= API_MINOR_MIN,
        "speech.dll at {dll} reports {version}"
    );
    assert!(
        version.release().is_some(),
        "speech.dll at {dll} reports no release version ({version})"
    );
    if let Some(expected) = non_empty_var("UMAYADO_EXPECTED_SPEECH_VERSION") {
        assert_eq!(
            version.release(),
            Some(expected.as_str()),
            "speech.dll at {dll} reports {version}, expected {expected}"
        );
    }
    Ok(())
}

#[test]
fn missing_library_is_reported() -> Result<(), String> {
    let path = Path::new("umayado-abi-smoke-no-such/speech.dll");
    let Err(error) = Engine::load_from(path) else {
        return Err(String::from("a missing speech.dll unexpectedly loaded"));
    };
    assert!(error.detail().contains("speech.dll"), "{error}");
    Ok(())
}
