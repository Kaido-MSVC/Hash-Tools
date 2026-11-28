use crate::i18n::message;

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{self, MaybeUninit};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr;

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_SYNCHRONOUS_IO_NONALERT,
    NtCreateFile,
};
use windows_sys::Win32::Foundation::{
    OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError,
    STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetDriveTypeW, GetFileInformationByHandle,
};

pub(crate) fn blocked() -> io::Error {
    message!(
        "路徑超出允許範圍，或含有連結、重新解析點或特殊名稱",
        "The path is outside the allowed folder or contains a link, reparse point, or special name",
        "パスが許可されたフォルダーの外にあるか、リンク、再解析ポイント、特殊な名前を含んでいます"
    )
    .io(io::ErrorKind::InvalidInput)
}

pub(crate) fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(crate) fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = MaybeUninit::uninit();
    // SAFETY: the file owns a live handle and the output points to writable storage.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call initializes the output structure.
    Ok(unsafe { info.assume_init() })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileId(u32, u32, u32);

impl From<BY_HANDLE_FILE_INFORMATION> for FileId {
    fn from(info: BY_HANDLE_FILE_INFORMATION) -> Self {
        Self(
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        )
    }
}

pub(crate) fn file_id(file: &File) -> io::Result<FileId> {
    file_info(file).map(FileId::from)
}

pub(crate) struct Root {
    // The open ancestors omit FILE_SHARE_DELETE to prevent directory moves during verification.
    folders: Vec<File>,
}

pub(crate) struct ScopedFile {
    pub(crate) file: File,
    pub(crate) id: FileId,
    _folders: Vec<File>,
}

impl Root {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(blocked());
        };
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            || components.next() != Some(Component::RootDir)
        {
            return Err(blocked());
        }
        let mut drive = PathBuf::from(prefix.as_os_str());
        drive.push(r"\");
        let wide: Vec<_> = drive.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: wide is a NUL-terminated Windows drive root.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        // Removable, fixed, optical and RAM disks are local. A mapped share is remote.
        if !matches!(kind, 2 | 3 | 5 | 6) {
            return Err(blocked());
        }
        let root = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(drive)?;
        if is_reparse(&root.metadata()?) {
            return Err(blocked());
        }
        let mut folders = vec![root];
        for component in components {
            let Component::Normal(name) = component else {
                return Err(blocked());
            };
            let parent = folders.last().expect("drive root is retained");
            folders.push(open_child(parent, name, ChildKind::Folder)?);
        }
        Ok(Self { folders })
    }

    pub(crate) fn open_file(&self, components: &[&str]) -> io::Result<ScopedFile> {
        let (leaf, parents) = components.split_last().ok_or_else(blocked)?;
        let root = self.folders.last().expect("verified root is retained");
        let mut folders = Vec::with_capacity(parents.len());
        for name in parents {
            folders.push(open_child(
                folders.last().unwrap_or(root),
                OsStr::new(name),
                ChildKind::Folder,
            )?);
        }
        let file = open_child(
            folders.last().unwrap_or(root),
            OsStr::new(leaf),
            ChildKind::File,
        )?;
        let info = file_info(&file)?;
        if info.nNumberOfLinks != 1 {
            return Err(blocked());
        }
        Ok(ScopedFile {
            file,
            id: info.into(),
            _folders: folders,
        })
    }

    pub(crate) fn id(&self) -> io::Result<FileId> {
        file_id(self.folders.last().expect("verified root is retained"))
    }
}

#[derive(Clone, Copy)]
enum ChildKind {
    Folder,
    File,
}

fn open_child(parent: &File, component: &OsStr, kind: ChildKind) -> io::Result<File> {
    let mut name: Vec<_> = component.encode_wide().collect();
    if name.iter().any(|unit| matches!(*unit, 0 | 47 | 58 | 92)) {
        return Err(blocked());
    }
    let bytes = u16::try_from(name.len().saturating_mul(2)).map_err(|_| blocked())?;
    let mut native_name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: u32::try_from(mem::size_of::<OBJECT_ATTRIBUTES>())
            .expect("ABI structure size fits"),
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &raw mut native_name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: ptr::null_mut(),
        SecurityQualityOfService: ptr::null_mut(),
    };
    let (file_type, share) = match kind {
        ChildKind::Folder => (FILE_DIRECTORY_FILE, FILE_SHARE_READ | FILE_SHARE_WRITE),
        ChildKind::File => (FILE_NON_DIRECTORY_FILE, FILE_SHARE_READ),
    };
    let mut handle = ptr::null_mut();
    let mut status_block = MaybeUninit::uninit();
    // SAFETY: the root handle is live, the name is one length-delimited component and all
    // input/output pointers remain valid until this synchronous native call returns.
    let status = unsafe {
        NtCreateFile(
            &raw mut handle,
            FILE_GENERIC_READ,
            &raw const attributes,
            status_block.as_mut_ptr(),
            ptr::null(),
            0,
            share,
            FILE_OPEN,
            file_type | FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        )
    };
    if status == STATUS_REPARSE_POINT_ENCOUNTERED {
        return Err(blocked());
    }
    if status < 0 {
        // SAFETY: this function maps any NTSTATUS value to a Win32 error code.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(i32::from_ne_bytes(
            code.to_ne_bytes(),
        )));
    }
    // SAFETY: a successful NtCreateFile call transfers ownership of this handle to the caller.
    let file = unsafe { File::from_raw_handle(handle) };
    if is_reparse(&file.metadata()?) {
        return Err(blocked());
    }
    Ok(file)
}
