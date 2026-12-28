use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::{NamedTempFile, TempPath};
use zip::ZipArchive;

use crate::{Result, Sha256Digest, UpdateFailure as Failure, parent};

// Only classic, single-disk, one-entry ZIPs with no archive comment. Check
// before ZipArchive allocates its index (which also coalesces duplicate names).
fn single_entry(file: &mut File) -> Result<Vec<u8>> {
    let mut local = [0; 30];
    file.read_exact(&mut local).map_err(|_| Failure::Install)?;
    let len = usize::from(u16::from_le_bytes([local[26], local[27]]));
    if &local[..4] != b"PK\x03\x04" || !(1..=255).contains(&len) {
        return Err(Failure::SourceRejected);
    }
    let mut name = vec![0; len];
    file.read_exact(&mut name).map_err(|_| Failure::Install)?;
    let mut locator = [0; 20];
    let mut end = [0; 22];
    let position = file
        .seek(SeekFrom::End(-42))
        .map_err(|_| Failure::Install)?;
    file.read_exact(&mut locator)
        .and_then(|()| file.read_exact(&mut end))
        .map_err(|_| Failure::Install)?;
    let directory_size = u32::from_le_bytes([end[12], end[13], end[14], end[15]]);
    let directory_start = u32::from_le_bytes([end[16], end[17], end[18], end[19]]);
    if &end[..12] != b"PK\x05\x06\0\0\0\0\x01\0\x01\0"
        || end[20..] != [0, 0]
        || &locator[..4] == b"PK\x06\x07"
        || u64::from(directory_size) + u64::from(directory_start) != position + 20
    {
        return Err(Failure::SourceRejected);
    }
    file.rewind().map_err(|_| Failure::Install)?;
    Ok(name)
}

pub(super) fn extract(path: &Path, cap: u64) -> Result<(TempPath, Sha256Digest)> {
    let mut file = File::open(path).map_err(|_| Failure::Install)?;
    let local_name = single_entry(&mut file)?;
    let mut zip = ZipArchive::new(file).map_err(|_| Failure::Install)?;
    if zip.len() != 1 || zip.offset() != 0 {
        return Err(Failure::SourceRejected);
    }
    let mut member = zip.by_index(0).map_err(|_| Failure::Install)?;
    let name = member.name().map_err(|_| Failure::SourceRejected)?;
    if !member.is_file()
        || member.encrypted()
        || member.header_start() != 0
        || member.name_raw() != local_name
        || name.as_bytes() != member.name_raw()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || !(name == "mihomo.exe"
            || (name.starts_with("mihomo-windows-")
                && Path::new(name.as_ref())
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))))
    {
        return Err(Failure::SourceRejected);
    }
    drop(name);
    let size = member.size();
    if size == 0 || size > cap {
        return Err(Failure::SizeMismatch);
    }
    // The member name never participates in a filesystem operation.
    let mut out = NamedTempFile::new_in(parent(path)?).map_err(|_| Failure::Install)?;
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut buffer = [0; 16384];
    loop {
        let n = member.read(&mut buffer).map_err(|_| Failure::Install)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > size || count > cap {
            return Err(Failure::SizeMismatch);
        }
        hash.update(&buffer[..n]);
        out.write_all(&buffer[..n]).map_err(|_| Failure::Install)?;
    }
    if count != size {
        return Err(Failure::SizeMismatch);
    }
    out.flush()
        .and_then(|()| out.as_file().sync_all())
        .map_err(|_| Failure::Install)?;
    Ok((out.into_temp_path(), Sha256Digest(hash.finalize().into())))
}
