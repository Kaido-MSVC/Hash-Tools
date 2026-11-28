use std::{fmt, io};

use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

use crate::generated::LocalizedText;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    System,
    TraditionalChinese,
    English,
    Japanese,
}

impl Language {
    pub(crate) fn from_index(index: i32) -> Self {
        match index {
            1 => Self::TraditionalChinese,
            2 => Self::English,
            3 => Self::Japanese,
            _ => Self::System,
        }
    }

    pub(crate) fn from_tag(tag: &str) -> Self {
        match tag {
            "zh-TW" => Self::TraditionalChinese,
            "en-US" => Self::English,
            "ja-JP" => Self::Japanese,
            _ => Self::System,
        }
    }

    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::TraditionalChinese => "zh-TW",
            Self::English => "en-US",
            Self::Japanese => "ja-JP",
        }
    }

    pub(crate) fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::TraditionalChinese => 1,
            Self::English => 2,
            Self::Japanese => 3,
        }
    }

    pub(crate) fn resolve(self) -> Self {
        if self != Self::System {
            return self;
        }
        // SAFETY: 這個 Windows API 沒有參數，會回傳目前使用者的顯示語言識別碼。
        Self::from_windows_ui_language(unsafe { GetUserDefaultUILanguage() })
    }

    fn from_windows_ui_language(langid: u16) -> Self {
        match langid {
            // 台灣、香港、澳門及繁體中文中性語系。
            0x0404 | 0x0c04 | 0x1404 | 0x7c04 => Self::TraditionalChinese,
            id if id & 0x03ff == 0x11 => Self::Japanese,
            _ => Self::English,
        }
    }

    pub(crate) fn select_catalog(self) -> Result<(), slint::SelectBundledTranslationError> {
        slint::select_bundled_translation(match self {
            Self::TraditionalChinese | Self::Japanese => self.tag(),
            _ => "en",
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Message([String; 3]);

impl Message {
    pub(crate) fn new(zh: String, en: String, ja: String) -> Self {
        Self([zh, en, ja])
    }

    pub(crate) fn same(text: String) -> Self {
        Self([text.clone(), text.clone(), text])
    }

    pub(crate) fn get(&self, language: Language) -> &str {
        match language {
            Language::TraditionalChinese => &self.0[0],
            Language::System | Language::English => &self.0[1],
            Language::Japanese => &self.0[2],
        }
    }

    pub(crate) fn map(&self, format: impl Fn(Language, &str) -> String) -> Self {
        Self::new(
            format(Language::TraditionalChinese, &self.0[0]),
            format(Language::English, &self.0[1]),
            format(Language::Japanese, &self.0[2]),
        )
    }

    pub(crate) fn io(self, kind: io::ErrorKind) -> io::Error {
        io::Error::new(kind, self)
    }
}

impl fmt::Display for Message {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.get(Language::English))
    }
}

impl std::error::Error for Message {}

impl From<Message> for LocalizedText {
    fn from(Message([zh, en, ja]): Message) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
            ja: ja.into(),
        }
    }
}

pub(crate) fn io_message(error: &io::Error) -> Message {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<Message>())
        .cloned()
        .unwrap_or_else(|| Message::same(error.to_string()))
}

macro_rules! message {
    ($zh:literal, $en:literal, $ja:literal $(, $arg:expr)* $(,)?) => {
        $crate::i18n::Message::new(
            format!($zh $(, $arg)*),
            format!($en $(, $arg)*),
            format!($ja $(, $arg)*),
        )
    };
}
pub(crate) use message;

#[cfg(test)]
mod tests {
    use super::Language;

    #[test]
    fn windows_display_language_maps_supported_variants_and_falls_back() {
        for (id, expected) in [
            (0x0404, Language::TraditionalChinese),
            (0x0c04, Language::TraditionalChinese),
            (0x1404, Language::TraditionalChinese),
            (0x0411, Language::Japanese),
            (0x0409, Language::English),
            (0x0809, Language::English),
            (0x040c, Language::English),
            (0x0804, Language::English),
            (0, Language::English),
        ] {
            assert_eq!(Language::from_windows_ui_language(id), expected);
        }
    }
}
