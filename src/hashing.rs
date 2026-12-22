use crate::i18n::{Message, io_message, message};

use std::ffi::OsStr;
use std::fmt::{self, Write as _};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use digest::Digest;
use md5::Md5;
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use sha3::{Keccak256, Sha3_256};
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
    Keccak256,
    Blake3,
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
            Self::Keccak256 => "Keccak-256",
            Self::Blake3 => "BLAKE3",
        }
    }

    pub(crate) fn manifest_name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5SUMS.txt",
            Self::Sha1 => "SHA1SUMS.txt",
            Self::Sha256 => "SHA256SUMS.txt",
            Self::Sha512 => "SHA512SUMS.txt",
            Self::Sha3_256 => "SHA3-256SUMS.txt",
            Self::Keccak256 => "KECCAK256SUMS.txt",
            Self::Blake3 => "BLAKE3SUMS.txt",
        }
    }

    /// Lists the algorithms whose digests have the form of `input`, most common first.
    ///
    /// Several algorithms produce 256-bit digests, so 64 digits yield all of them.
    pub(crate) fn candidates(input: &str) -> &'static [Self] {
        let input = hex_digits(input);
        if !input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return &[];
        }
        match input.len() {
            32 => &[Self::Md5],
            40 => &[Self::Sha1],
            64 => &[Self::Sha256, Self::Sha3_256, Self::Keccak256, Self::Blake3],
            128 => &[Self::Sha512],
            _ => &[],
        }
    }

    /// Lists the algorithms to try for `input`, limited to `chosen` when the user picked one.
    ///
    /// Returns nothing when `input` cannot be a digest of the chosen algorithm.
    pub(crate) fn choices(input: &str, chosen: Option<Self>) -> &'static [Self] {
        let candidates = Self::candidates(input);
        match chosen {
            None => candidates,
            Some(chosen) => candidates
                .iter()
                .find(|kind| **kind == chosen)
                .map_or(&[], slice::from_ref),
        }
    }

    /// Returns the length of the digest in hexadecimal digits.
    pub(crate) fn digits(self) -> usize {
        match self {
            Self::Md5 => 32,
            Self::Sha1 => 40,
            Self::Sha256 | Self::Sha3_256 | Self::Keccak256 | Self::Blake3 => 64,
            Self::Sha512 => 128,
        }
    }

    /// Reads the meaning of 64-digit entries from a checksum list's file name.
    ///
    /// GNU untagged lists do not name their algorithm. The extension decides first, so
    /// `keccak256-tool.zip.sha256` holds SHA-256 digests. Otherwise the name must refer to a
    /// list, as in `KECCAK256SUMS.txt`, because a bare mention may belong to the listed file.
    /// Returns `None` when the name does not settle the algorithm.
    pub(crate) fn for_list(list: &Path) -> Option<Self> {
        fn normalized(part: Option<&OsStr>) -> String {
            part.unwrap_or_default()
                .to_string_lossy()
                .chars()
                .filter(|ch| !matches!(ch, '-' | '_'))
                .collect::<String>()
                .to_ascii_lowercase()
        }
        fn from_tag(name: &str) -> Option<Algorithm> {
            let tag = name
                .strip_suffix("sums")
                .or_else(|| name.strip_suffix("sum"))
                .unwrap_or(name);
            match tag {
                "sha256" => Some(Algorithm::Sha256),
                "sha3256" => Some(Algorithm::Sha3_256),
                "keccak256" => Some(Algorithm::Keccak256),
                "blake3" | "b3" => Some(Algorithm::Blake3),
                _ => None,
            }
        }
        let extension = normalized(list.extension());
        let stem = normalized(list.file_stem());
        from_tag(&extension)
            .or_else(|| from_tag(&stem))
            .or_else(|| {
                [
                    ("sha256sum", Self::Sha256),
                    ("keccak256sum", Self::Keccak256),
                    ("blake3sum", Self::Blake3),
                    // v0.3.0 accepted any mention of SHA3-256.
                    ("sha3256", Self::Sha3_256),
                ]
                .into_iter()
                .find_map(|(mention, kind)| stem.contains(mention).then_some(kind))
            })
    }
}

/// Strips surrounding spaces and the `0x` prefix that Ethereum tools add to hashes.
pub(crate) fn hex_digits(input: &str) -> &str {
    let input = input.trim();
    input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
        .unwrap_or(input)
}

enum Hasher {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
    Sha3_256(Sha3_256),
    /// The original Keccak submission used by Ethereum. Its padding differs from FIPS 202.
    Keccak256(Keccak256),
    /// Boxed because its state is much larger than the others.
    Blake3(Box<blake3::Hasher>),
}

impl Hasher {
    fn new(algorithm: Algorithm) -> Self {
        match algorithm {
            Algorithm::Md5 => Self::Md5(Md5::new()),
            Algorithm::Sha1 => Self::Sha1(Sha1::new()),
            Algorithm::Sha256 => Self::Sha256(Sha256::new()),
            Algorithm::Sha512 => Self::Sha512(Sha512::new()),
            Algorithm::Sha3_256 => Self::Sha3_256(Sha3_256::new()),
            Algorithm::Keccak256 => Self::Keccak256(Keccak256::new()),
            Algorithm::Blake3 => Self::Blake3(Box::new(blake3::Hasher::new())),
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(state) => state.update(bytes),
            Self::Sha1(state) => state.update(bytes),
            Self::Sha256(state) => state.update(bytes),
            Self::Sha512(state) => state.update(bytes),
            Self::Sha3_256(state) => state.update(bytes),
            Self::Keccak256(state) => state.update(bytes),
            Self::Blake3(state) => {
                state.update(bytes);
            }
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
            Self::Keccak256(state) => hex(&state.finalize()),
            Self::Blake3(state) => hex(state.finalize().as_bytes()),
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

    /// Returns the algorithm whose digest equals `expected`.
    ///
    /// Letter case, surrounding spaces, and a `0x` prefix do not matter.
    pub(crate) fn find(&self, expected: &str) -> Option<Algorithm> {
        let expected = hex_digits(expected);
        self.values
            .iter()
            .find_map(|(kind, value)| value.eq_ignore_ascii_case(expected).then_some(*kind))
    }

    /// Lists the digests, naming the algorithms only when there are several.
    pub(crate) fn unlabeled(&self, upper: HexCase) -> String {
        match self.values.as_slice() {
            [(_, value)] => display_hex(value, upper),
            _ => self.formatted(upper),
        }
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

/// Smallest read worth sharing among threads. Below it, starting threads costs too much.
const PARALLEL_BYTES: usize = 256 * 1024;

/// Feeds `bytes` to every state, using one thread per state for large reads.
///
/// The slowest algorithm then sets the pace instead of the sum of all of them.
fn update_all(states: &mut [Hasher], bytes: &[u8]) -> io::Result<()> {
    if bytes.len() < PARALLEL_BYTES {
        for state in states {
            state.update(bytes);
        }
        return Ok(());
    }
    let Some((first, rest)) = states.split_first_mut() else {
        return Ok(());
    };
    thread::scope(|scope| {
        for state in rest {
            thread::Builder::new().spawn_scoped(scope, || state.update(bytes))?;
        }
        first.update(bytes);
        Ok(())
    })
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
        update_all(&mut states, &buffer[..count])?;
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
