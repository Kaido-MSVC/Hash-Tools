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
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Algorithm {
    Md5,
    Sha1,
    #[default]
    Sha256,
    Sha512,
}

impl Algorithm {
    pub(crate) const ALL: [Self; 4] = [Self::Md5, Self::Sha1, Self::Sha256, Self::Sha512];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Md5 => 0,
            Self::Sha1 => 1,
            Self::Sha256 => 2,
            Self::Sha512 => 3,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        ["MD5", "SHA-1", "SHA-256", "SHA-512"][self.index()]
    }

    pub(crate) fn manifest_name(self) -> &'static str {
        [
            "MD5SUMS.txt",
            "SHA1SUMS.txt",
            "SHA256SUMS.txt",
            "SHA512SUMS.txt",
        ][self.index()]
    }

    pub(crate) fn identify(input: &str) -> Option<Self> {
        let input = input.trim();
        if !input.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        match input.len() {
            32 => Some(Self::Md5),
            40 => Some(Self::Sha1),
            64 => Some(Self::Sha256),
            128 => Some(Self::Sha512),
            _ => None,
        }
    }
}

enum Hasher {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    fn new(algorithm: Algorithm) -> Self {
        match algorithm {
            Algorithm::Md5 => Self::Md5(Md5::new()),
            Algorithm::Sha1 => Self::Sha1(Sha1::new()),
            Algorithm::Sha256 => Self::Sha256(Sha256::new()),
            Algorithm::Sha512 => Self::Sha512(Sha512::new()),
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(state) => state.update(bytes),
            Self::Sha1(state) => state.update(bytes),
            Self::Sha256(state) => state.update(bytes),
            Self::Sha512(state) => state.update(bytes),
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

impl fmt::Display for HashError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("已取消"),
            Self::Changed => formatter.write_str("檔案在計算期間發生變更"),
            Self::Read(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                formatter.write_str("沒有檔案讀取權限")
            }
            Self::Read(error) if error.raw_os_error() == Some(32) => {
                formatter.write_str("檔案正由其他程式寫入或鎖定")
            }
            Self::Read(error) => write!(formatter, "無法讀取檔案（{error}）"),
        }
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
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "僅支援一般檔案").into());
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
