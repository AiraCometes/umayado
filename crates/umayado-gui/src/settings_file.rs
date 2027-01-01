use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use umayado_ui_model::settings::Settings;

pub(crate) fn path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("UMAYADO_SETTINGS").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("LOCALAPPDATA")
        .filter(|base| !base.is_empty())
        .map(|base| PathBuf::from(base).join("umayado").join("settings.txt"))
}

pub(crate) fn load(path: &Path) -> Result<Settings, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Settings::decode(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error.to_string()),
    }
}

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);

pub(crate) fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut temporary = path.as_os_str().to_os_string();
    let serial = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
    temporary.push(format!(".{}-{serial}.tmp", std::process::id()));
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
    use std::collections::BTreeMap;

    use umayado_ui_model::layout::{FontConfig, ViewPreset};
    use umayado_ui_model::settings::{JkDirection, JobSettings, Limit, Settings, ViewSettings};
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
                at_once: Limit::new(2).unwrap(),
            },
            view: ViewSettings {
                preset: ViewPreset::Taidan,
                theme: ThemeSelection {
                    mode: ThemeMode::Dark,
                    palette: PaletteId::RosePine,
                },
                font: FontConfig::new(Some("Yu Mincho".to_owned()), 19, 180),
            },
            jk_direction: JkDirection::default(),
            models_folder: Some("D:\\models".to_owned()),
            sidebar: umayado_ui_model::settings::SidebarSettings {
                width: Some(321),
                folded: true,
            },
            edit_keys: umayado_ui_model::shortcuts::EditPlaybackKeys::decode_fields([
                Some("ctrl+p"),
                Some("shift+enter"),
                Some("alt+left"),
                Some("alt+right"),
            ]),
            check_updates_on_startup: false,
            extra: BTreeMap::from([
                ("future_key".to_owned(), "kept".to_owned()),
                ("with".to_owned(), "equals=inside".to_owned()),
            ]),
        }
    }

    fn only_file_in(path: &Path) -> String {
        let names: Vec<String> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        names.concat()
    }

    #[test]
    fn two_savers_never_publish_each_others_settings() {
        let dir = TempDir::new();
        let path = dir.join("settings.txt");
        for _ in 0..100 {
            let (first, second) = (sample("first"), sample("second"));
            let (saved_first, saved_second) = std::thread::scope(|scope| {
                let one = scope.spawn(|| save(&path, &first).is_ok());
                let two = scope.spawn(|| save(&path, &second).is_ok());
                (one.join().unwrap(), two.join().unwrap())
            });
            let kept = load(&path).unwrap();
            assert!(saved_first || saved_second);
            assert!((saved_first && kept == first) || (saved_second && kept == second));
        }
        assert_eq!(only_file_in(&path), "settings.txt");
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
        assert_eq!(only_file_in(&path), "settings.txt");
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
    fn unknown_keys_and_update_preference_survive_save_and_load() {
        let dir = TempDir::new();
        let path = dir.join("settings.txt");
        let mut settings = sample("demo/model@v1:Q8_0");
        settings.check_updates_on_startup = false;
        save(&path, &settings).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("check_updates_on_startup=false\n"), "{text}");
        assert!(text.contains("future_key=kept\n"), "{text}");
        assert!(text.contains("with=equals=inside\n"), "{text}");
        let loaded = load(&path).unwrap();
        assert!(!loaded.check_updates_on_startup);
        assert_eq!(
            loaded.extra.get("future_key").map(String::as_str),
            Some("kept")
        );
        assert_eq!(
            loaded.extra.get("with").map(String::as_str),
            Some("equals=inside")
        );
        assert_eq!(loaded, settings);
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
