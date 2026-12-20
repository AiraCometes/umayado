use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use umayado_ui_model::settings::Settings;

/// `UMAYADO_SETTINGS` when set, else `%LOCALAPPDATA%\umayado\settings.txt`.
pub(crate) fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("UMAYADO_SETTINGS").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|base| !base.is_empty())
        .map(|base| PathBuf::from(base).join("umayado").join("settings.txt"))
}

/// Reads the settings. A missing file gives the defaults; another error is
/// returned for the strip.
pub(crate) fn load(path: &Path) -> Result<Settings, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Settings::decode(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error.to_string()),
    }
}

/// Writes a temporary file beside `path` and renames it into place, creating
/// the folder when needed.
pub(crate) fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, settings.encode()).map_err(|error| error.to_string())?;
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use umayado_ui_model::layout::{FontConfig, ViewPreset};
    use umayado_ui_model::settings::{JobSettings, Settings, ViewSettings};
    use umayado_ui_model::theme::{PaletteId, ThemeMode, ThemeSelection};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("umayado-settings-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample(asr: &str) -> Settings {
        Settings {
            job: JobSettings {
                asr: Some(asr.to_owned()),
                vad: Some("demo/silero-vad@v6.2:F32".to_owned()),
                diarize: false,
                diarizer: Some("demo/pyannote@v1:Q8_0".to_owned()),
            },
            view: ViewSettings {
                preset: ViewPreset::Taidan,
                theme: ThemeSelection {
                    mode: ThemeMode::Dark,
                    palette: PaletteId::RosePine,
                },
                font: FontConfig::new(Some("Yu Mincho".to_owned()), 19, 180),
            },
        }
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = TempDir::new();
        assert_eq!(load(&dir.join("missing.txt")), Ok(Settings::default()));
    }

    #[test]
    fn settings_written_then_read_back_and_the_folder_is_created() {
        let dir = TempDir::new();
        let path = dir.join("nested/umayado/settings.txt");
        let settings = sample("demo/parakeet@v1:Q8_0");
        save(&path, &settings).unwrap();
        assert_eq!(load(&path), Ok(settings));
        assert!(!PathBuf::from(format!("{}.tmp", path.display())).exists());
    }

    #[test]
    fn a_second_save_replaces_the_existing_file() {
        let dir = TempDir::new();
        let path = dir.join("settings.txt");
        save(&path, &sample("first")).unwrap();
        let second = sample("second");
        save(&path, &second).unwrap();
        assert_eq!(load(&path), Ok(second));
    }

    #[test]
    fn a_read_error_and_a_write_error_are_reported() {
        let dir = TempDir::new();
        let folder = dir.join("settings-as-folder");
        fs::create_dir_all(&folder).unwrap();
        assert!(load(&folder).is_err());

        let blocker = dir.join("blocker");
        fs::write(&blocker, b"not a folder").unwrap();
        let path = blocker.join("settings.txt");
        assert!(save(&path, &Settings::default()).is_err());
    }
}
