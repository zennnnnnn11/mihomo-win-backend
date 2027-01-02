//! Single-component, no-follow opens beneath a live directory. User purge only.
use super::{Error, File, OsStr, OsString, OsStringExt, Result, handle, wide};
use crate::native::bytes;
use std::{io, mem::offset_of, os::windows::io::FromRawHandle};
use windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_OPEN, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
            NtCreateFile,
        },
    },
    Win32::{
        Foundation::{
            ERROR_DIR_NOT_EMPTY, ERROR_NO_MORE_FILES, HANDLE, OBJ_CASE_INSENSITIVE,
            RtlNtStatusToDosError, STATUS_OBJECT_NAME_NOT_FOUND, UNICODE_STRING,
        },
        Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA,
            FileDispositionInfo, FileIdBothDirectoryInfo, GetFileInformationByHandleEx,
            SYNCHRONIZE, SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
    core::{HRESULT, PWSTR},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Ancestor,
    Probe,
    Directory,
    Leaf,
    Lock,
}

pub(super) fn open(parent: &File, name: &OsStr, access: Access) -> Result<Option<File>> {
    let text = name.to_str().ok_or(Error::Invalid("path encoding"))?;
    if text.is_empty() || text.contains(['/', '\\', ':']) || text.ends_with(['.', ' ']) {
        return Err(Error::Invalid("relative component"));
    }
    let mut units = wide(name)?;
    let length = u16::try_from((units.len() - 1) * 2)?;
    let component = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: PWSTR(units.as_mut_ptr()),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: bytes::<OBJECT_ATTRIBUTES>()?,
        RootDirectory: handle(parent),
        ObjectName: &raw const component,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let (rights, share) = match access {
        Access::Ancestor | Access::Probe => {
            (FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE)
        }
        Access::Directory => (FILE_LIST_DIRECTORY | DELETE, FILE_SHARE_READ),
        Access::Leaf => (DELETE, FILE_SHARE_READ),
        Access::Lock => (DELETE | FILE_WRITE_DATA, FILE_SHARE_READ),
    };
    let mut raw = HANDLE::default();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The directory, counted single name, attributes and both output slots
    // live through synchronous completion. No EA, asynchronous I/O or delete-on-close.
    let result = unsafe {
        NtCreateFile(
            &raw mut raw,
            rights | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &raw const attrs,
            &raw mut status,
            None,
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES::default(),
            share,
            if access == Access::Lock {
                FILE_OPEN_IF
            } else {
                FILE_OPEN
            },
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            None,
            0,
        )
    };
    if result == STATUS_OBJECT_NAME_NOT_FOUND && access != Access::Lock {
        return Ok(None);
    }
    if result.is_err() {
        // SAFETY: Pure conversion of the returned NT status, no last-error dependency.
        let code = unsafe { RtlNtStatusToDosError(result) };
        return Err(io::Error::from_raw_os_error(code.cast_signed()).into());
    }
    // SAFETY: Successful synchronous open transfers a unique closable file handle.
    Ok(Some(unsafe { File::from_raw_handle(raw.0) }))
}

pub(super) fn names(dir: &File, mut visit: impl FnMut(&OsStr) -> Result<()>) -> Result<()> {
    let mut block = [0u64; 1024];
    let len = u32::try_from(size_of_val(&block))?;
    loop {
        // SAFETY: The live directory has list access. The aligned buffer holds len writable bytes.
        let result = unsafe {
            GetFileInformationByHandleEx(
                handle(dir),
                FileIdBothDirectoryInfo,
                block.as_mut_ptr().cast(),
                len,
            )
        };
        if let Err(e) = result {
            if e.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) {
                return Ok(());
            }
            return Err(e.into());
        }
        // SAFETY: All storage is initialized, and u64 storage has sufficient alignment for u16.
        let mut words =
            unsafe { std::slice::from_raw_parts(block.as_ptr().cast::<u16>(), len as usize / 2) };
        loop {
            const NAME: usize = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName) / 2;
            if size_of_val(words) < size_of::<FILE_ID_BOTH_DIR_INFO>() {
                return Err(Error::Invalid("directory record"));
            }
            // SAFETY: The checked fixed prefix fits and consists entirely of integer fields.
            let entry = unsafe {
                words
                    .as_ptr()
                    .cast::<FILE_ID_BOTH_DIR_INFO>()
                    .read_unaligned()
            };
            let next = entry.NextEntryOffset as usize;
            let end = NAME + entry.FileNameLength as usize / 2;
            if entry.FileNameLength % 2 != 0
                || end > words.len()
                || (next != 0 && (next % 8 != 0 || next / 2 < end || next / 2 > words.len()))
            {
                return Err(Error::Invalid("directory entry length"));
            }
            visit(&OsString::from_wide(&words[NAME..end]))?;
            if next == 0 {
                break;
            }
            words = &words[next / 2..];
        }
    }
}

pub(super) fn remove(file: File, directory: bool) -> Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let size = bytes::<FILE_DISPOSITION_INFO>()?;
    // SAFETY: The checked DELETE handle is retained until disposition is set.
    // The class and size describe the initialized input for this synchronous call.
    let result = unsafe {
        SetFileInformationByHandle(
            handle(&file),
            FileDispositionInfo,
            (&raw const info).cast(),
            size,
        )
    };
    drop(file);
    if let Err(e) = result
        && !(directory && e.code() == HRESULT::from_win32(ERROR_DIR_NOT_EMPTY.0))
    {
        return Err(e.into());
    }
    Ok(())
}
