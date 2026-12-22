use crate::i18n::{Message, io_message, message};

use std::fmt::{self, Write as _};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use digest::Digest;
use md5::Md5;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use sha3::Sha3_256;
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

/// Defines [`Algorithm`] and [`Algorithm::ALL`] from one list, so neither can miss a variant.
macro_rules! algorithms {
    ($($(#[$attribute:meta])* $variant:ident,)+) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub(crate) enum Algorithm {
            $($(#[$attribute])* $variant,)+
        }

        impl Algorithm {
            pub(crate) const ALL: [Self; [$(stringify!($variant)),+].len()] =
                [$(Self::$variant),+];
        }
    };
}

// The order is the display order. `Data.algorithm-names` in main.slint repeats it.
algorithms! {
    Md5,
    Sha1,
    #[default]
    Sha256,
    Sha512,
    Sha3_256,
}

impl Algorithm {
    pub(crate) fn index(self) -> usize {
        Self::ALL
            .into_iter()
            .position(|kind| kind == self)
            .expect("ALL holds every variant")
    }

    /// Returns the fixed name used in results, reports, and the settings file.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha512 => "SHA-512",
            Self::Sha3_256 => "SHA3-256",
        }
    }

    pub(crate) fn manifest_name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5SUMS.txt",
            Self::Sha1 => "SHA1SUMS.txt",
            Self::Sha256 => "SHA256SUMS.txt",
            Self::Sha512 => "SHA512SUMS.txt",
            Self::Sha3_256 => "SHA3-256SUMS.txt",
        }
    }

    /// Lists the algorithms whose digests have the form of `input`, most common first.
    ///
    /// SHA-256 and SHA3-256 digests have the same length, so 64 digits yield both.
    pub(crate) fn candidates(input: &str) -> &'static [Self] {
        let input = input.trim();
        if !input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return &[];
        }
        match input.len() {
            32 => &[Self::Md5],
            40 => &[Self::Sha1],
            64 => &[Self::Sha256, Self::Sha3_256],
            128 => &[Self::Sha512],
            _ => &[],
        }
    }

    /// Chooses the meaning of 64-digit entries from a checksum list's file name.
    ///
    /// GNU untagged lists do not name their algorithm. Names such as `SHA3-256SUMS.txt`
    /// and `file.iso.sha3-256` select SHA3-256; every other list keeps meaning SHA-256.
    pub(crate) fn for_list(list: &Path) -> Self {
        let name: String = list
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .filter(|ch| !matches!(ch, '-' | '_'))
            .collect();
        if name.to_ascii_lowercase().contains("sha3256") {
            Self::Sha3_256
        } else {
            Self::Sha256
        }
    }
}

enum Hasher {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
    Sha3_256(Sha3_256),
}

impl Hasher {
    fn new(algorithm: Algorithm) -> Self {
        match algorithm {
            Algorithm::Md5 => Self::Md5(Md5::new()),
            Algorithm::Sha1 => Self::Sha1(Sha1::new()),
            Algorithm::Sha256 => Self::Sha256(Sha256::new()),
            Algorithm::Sha512 => Self::Sha512(Sha512::new()),
            Algorithm::Sha3_256 => Self::Sha3_256(Sha3_256::new()),
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(state) => state.update(bytes),
            Self::Sha1(state) => state.update(bytes),
            Self::Sha256(state) => state.update(bytes),
            Self::Sha512(state) => state.update(bytes),
            Self::Sha3_256(state) => state.update(bytes),
        }
    }

    fn finish(self) -> String {
        fn hex(bytes: &[u8]) -> String {
            let mut result = String::with_capacity(bytes.len() * 2);
            for byte in bytes {
                write!(result, "{byte:02x}").expect("writing to String is infallible");
            }
            result
        }
        match self {
            Self::Md5(state) => hex(&state.finalize()),
            Self::Sha1(state) => hex(&state.finalize()),
            Self::Sha256(state) => hex(&state.finalize()),
            Self::Sha512(state) => hex(&state.finalize()),
            Self::Sha3_256(state) => hex(&state.finalize()),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Digests {
    pub(crate) bytes: u64,
    pub(crate) values: Vec<(Algorithm, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HexCase {
    #[default]
    Lower,
    Upper,
}

impl From<bool> for HexCase {
    fn from(uppercase: bool) -> Self {
        if uppercase { Self::Upper } else { Self::Lower }
    }
}

impl Digests {
    pub(crate) fn value(&self, algorithm: Algorithm) -> Option<&str> {
        self.values
            .iter()
            .find_map(|(kind, value)| (*kind == algorithm).then_some(value.as_str()))
    }

    pub(crate) fn formatted(&self, upper: HexCase) -> String {
        self.values
            .iter()
            .map(|(kind, value)| format!("{}  {}", kind.name(), display_hex(value, upper)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub(crate) fn display_hex(text: &str, upper: HexCase) -> String {
    if upper == HexCase::Upper {
        text.to_ascii_uppercase()
    } else {
        text.to_owned()
    }
}

#[derive(Debug)]
pub(crate) enum HashError {
    Cancelled,
    Changed,
    Read(io::Error),
}

impl From<io::Error> for HashError {
    fn from(error: io::Error) -> Self {
        Self::Read(error)
    }
}

impl HashError {
    pub(crate) fn message(&self) -> Message {
        match self {
            Self::Cancelled => message!("已取消", "Canceled", "キャンセルされました"),
            Self::Changed => message!(
                "檔案在計算期間發生變更",
                "The file changed while hashing",
                "計算中にファイルが変更されました"
            ),
            Self::Read(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                message!(
                    "沒有檔案讀取權限",
                    "Permission to read the file was denied",
                    "ファイルの読み取りアクセスが拒否されました"
                )
            }
            Self::Read(error) if error.raw_os_error() == Some(32) => {
                message!(
                    "檔案正由其他程式寫入或鎖定",
                    "Another program is writing to or has locked the file",
                    "別のアプリがファイルに書き込んでいるか、ロックしています"
                )
            }
            Self::Read(error) => io_message(error).map(|language, detail| match language {
                crate::i18n::Language::TraditionalChinese => format!("無法讀取檔案（{detail}）"),
                crate::i18n::Language::Japanese => {
                    format!("ファイルを読み取れませんでした（{detail}）")
                }
                _ => format!("Could not read the file ({detail})"),
            }),
        }
    }
}

impl fmt::Display for HashError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.message().fmt(formatter)
    }
}

pub(crate) fn open_source(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

pub(crate) fn hash_file(
    mut file: &File,
    algorithms: &[Algorithm],
    stop: &AtomicBool,
    buffer: &mut [u8],
    mut progress: impl FnMut(u64, u64),
) -> Result<Digests, HashError> {
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(message!(
            "僅支援一般檔案",
            "Only regular files are supported",
            "通常のファイルのみ対応しています"
        )
        .io(io::ErrorKind::InvalidInput)
        .into());
    }
    let length = before.len();
    let modified = before.modified()?;
    let mut states: Vec<_> = algorithms.iter().copied().map(Hasher::new).collect();
    let mut done = 0_u64;
    progress(done, length);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(HashError::Cancelled);
        }
        let count = match file.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            break;
        }
        done = done.saturating_add(u64::try_from(count).expect("x64 byte count fits in u64"));
        if done > length {
            return Err(HashError::Changed);
        }
        for state in &mut states {
            state.update(&buffer[..count]);
        }
        progress(done, length);
    }
    let after = file.metadata()?;
    if stop.load(Ordering::Relaxed) {
        return Err(HashError::Cancelled);
    }
    if done != length || after.len() != length || after.modified()? != modified {
        return Err(HashError::Changed);
    }
    let values = algorithms
        .iter()
        .copied()
        .zip(states.into_iter().map(Hasher::finish))
        .collect();
    Ok(Digests {
        bytes: done,
        values,
    })
}

pub(crate) const BUFFER_SIZE: usize = 1024 * 1024;
