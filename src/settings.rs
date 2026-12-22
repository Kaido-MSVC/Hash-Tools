use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;

use crate::hashing::Algorithm;
use crate::i18n::{Language, message};

#[derive(Default, Clone, Copy)]
pub(crate) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

impl Theme {
    pub(crate) fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub(crate) fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }
}

pub(crate) struct Settings {
    pub(crate) language: Language,
    pub(crate) theme: Theme,
    pub(crate) upper: bool,
    pub(crate) algorithm: Algorithm,
    pub(crate) recursive: bool,
    pub(crate) remember: bool,
    pub(crate) directory: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            theme: Theme::System,
            upper: false,
            algorithm: Algorithm::Sha256,
            recursive: false,
            remember: true,
            directory: None,
        }
    }
}

impl Settings {
    fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("Hash Tools")
                .join("settings-v1.txt"),
        )
    }

    pub(crate) fn load() -> Self {
        let Some(contents) = Self::path()
            .and_then(|path| File::open(path).ok())
            .and_then(|file| {
                let mut text = String::new();
                file.take(65_537).read_to_string(&mut text).ok()?;
                (text.len() <= 65_536).then_some(text)
            })
        else {
            return Self::default();
        };
        Self::parse(&contents).unwrap_or_default()
    }

    fn parse(contents: &str) -> Option<Self> {
        let mut settings = Self::default();
        let mut lines = contents.lines();
        if lines.next()? != "hash-tools-settings=1" {
            return None;
        }
        for line in lines {
            let (key, value) = line.split_once('=')?;
            match key {
                "language" => settings.language = Language::from_tag(value),
                "theme" => {
                    settings.theme = match value {
                        "0" => Theme::System,
                        "1" => Theme::Light,
                        "2" => Theme::Dark,
                        _ => return None,
                    }
                }
                "upper" => settings.upper = value.parse().ok()?,
                "algorithm" => {
                    settings.algorithm = Algorithm::ALL
                        .into_iter()
                        .find(|kind| kind.name() == value)?;
                }
                "recursive" => settings.recursive = value.parse().ok()?,
                "remember" => settings.remember = value.parse().ok()?,
                "directory" => {
                    let path = PathBuf::from(value);
                    settings.directory = path.is_absolute().then_some(path);
                }
                _ => {}
            }
        }
        if !settings.remember {
            settings.directory = None;
        }
        Some(settings)
    }

    pub(crate) fn save(&self) -> io::Result<()> {
        let path = Self::path().ok_or_else(|| {
            message!(
                "找不到使用者設定資料夾",
                "The user settings folder is unavailable",
                "ユーザー設定フォルダーが見つかりません"
            )
            .io(io::ErrorKind::Other)
        })?;
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> io::Result<()> {
        let directory = path.parent().expect("settings file has a parent");
        fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        writeln!(
            file,
            "hash-tools-settings=1\nlanguage={}\ntheme={}\nupper={}\nalgorithm={}\nrecursive={}\nremember={}",
            self.language.tag(),
            self.theme.index(),
            self.upper,
            self.algorithm.name(),
            self.recursive,
            self.remember
        )?;
        if let Some(path) = self
            .directory
            .as_ref()
            .and_then(|path| path.to_str())
            .filter(|_| self.remember)
        {
            writeln!(file, "directory={path}")?;
        }
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_and_round_trips_with_existing_preferences() {
        let legacy = "hash-tools-settings=1\nupper=true\nalgorithm=SHA-512";
        let mut settings = Settings::parse(legacy).expect("valid legacy settings");
        assert_eq!(settings.language, Language::System);
        let unknown = format!("{legacy}\nlanguage=fr-FR");
        assert_eq!(
            Settings::parse(&unknown).expect("valid settings").language,
            Language::System
        );

        let root = tempfile::tempdir().expect("test settings directory");
        let path = root.path().join("settings-v1.txt");
        for language in [
            Language::TraditionalChinese,
            Language::English,
            Language::Japanese,
            Language::System,
        ] {
            settings.language = language;
            settings.save_to(&path).expect("save isolated settings");
            let contents = fs::read_to_string(&path).expect("read saved settings");
            let saved = Settings::parse(&contents).expect("parse saved settings");
            assert_eq!(saved.language, language);
            assert!(saved.upper);
            assert_eq!(saved.algorithm, Algorithm::Sha512);
        }
    }

    #[test]
    fn every_algorithm_round_trips_as_the_default() {
        let root = tempfile::tempdir().expect("test settings directory");
        let path = root.path().join("settings-v1.txt");
        for algorithm in Algorithm::ALL {
            let settings = Settings {
                algorithm,
                ..Settings::default()
            };
            settings.save_to(&path).expect("save isolated settings");
            let contents = fs::read_to_string(&path).expect("read saved settings");
            let saved = Settings::parse(&contents).expect("parse saved settings");
            assert_eq!(saved.algorithm, algorithm);
        }
    }

    #[test]
    fn settings_reject_corruption_and_discard_forgotten_directory() {
        assert!(Settings::parse("hash-tools-settings=2\nupper=false").is_none());
        assert!(Settings::parse("hash-tools-settings=1\nupper=invalid").is_none());
        assert!(Settings::parse("hash-tools-settings=1\nalgorithm=other").is_none());
        let settings =
            Settings::parse("hash-tools-settings=1\nremember=false\ndirectory=C:\\fixture")
                .expect("valid settings");
        assert!(settings.directory.is_none());
        assert_eq!(settings.algorithm, Algorithm::Sha256);
    }
}
