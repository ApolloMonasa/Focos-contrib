//! 解包标准 newc CPIO 到调用方提供的根文件系统。

use super::{FsError, NodeKind, OpenFlags, Vfs};

const HEADER_SIZE: usize = 110;
const DIRECTORY: u32 = 0o040000;
const REGULAR: u32 = 0o100000;
const SYMLINK: u32 = 0o120000;

pub fn unpack_newc_cpio(vfs: &Vfs, mut archive: &[u8]) -> Result<(), FsError> {
    while let Some(header) = archive.get(..HEADER_SIZE) {
        if &header[..6] != b"070701" {
            return Err(FsError::Corrupted);
        }
        let mut fields = [0; 13];
        for (field, hex) in fields.iter_mut().zip(header[6..].as_chunks::<8>().0) {
            *field = hex.iter().try_fold(0u32, |value, &digit| {
                let digit = (digit as char).to_digit(16).ok_or(FsError::Corrupted)?;
                Ok::<_, FsError>(value * 16 + digit)
            })?;
        }
        let [_, mode, uid, gid, _, _, size, _, _, _, _, name_size, _] = fields;
        let name_end = HEADER_SIZE
            .checked_add(name_size as usize)
            .ok_or(FsError::Corrupted)?;
        let name = archive
            .get(HEADER_SIZE..name_end)
            .and_then(|name| name.strip_suffix(b"\0"))
            .filter(|name| !name.is_empty() && !name.contains(&0))
            .ok_or(FsError::Corrupted)?;
        let name = core::str::from_utf8(name).map_err(|_| FsError::InvalidInput)?;
        let data_start = aligned(name_end)?;
        let data_end = data_start
            .checked_add(size as usize)
            .ok_or(FsError::Corrupted)?;
        let data = archive
            .get(data_start..data_end)
            .ok_or(FsError::Corrupted)?;
        archive = archive
            .get(aligned(data_end)?..)
            .ok_or(FsError::Corrupted)?;
        if name == "TRAILER!!!" {
            return Ok(());
        }
        if name.split('/').any(|part| part == "..") {
            return Err(FsError::InvalidInput);
        }

        let path = name.trim_end_matches('/');
        let permissions = (mode & 0o7777) as u16;
        let kind = mode & 0o170000;
        if path.split('/').all(|part| matches!(part, "" | ".")) {
            if kind != DIRECTORY {
                return Err(FsError::InvalidInput);
            }
            continue;
        }
        for (end, _) in path.match_indices('/') {
            if end != 0 {
                ensure_directory(vfs, &path[..end], 0o755)?;
            }
        }

        match kind {
            DIRECTORY => {
                ensure_directory(vfs, path, permissions)?;
                vfs.set_mode("/", path, false, permissions)?;
            }
            REGULAR => {
                let file = vfs.open(
                    "/",
                    path,
                    OpenFlags::CREAT | OpenFlags::WRONLY | OpenFlags::TRUNC | OpenFlags::NOFOLLOW,
                    permissions,
                )?;
                let mut remaining = data;
                while !remaining.is_empty() {
                    let written = file.write(remaining)?;
                    if written == 0 {
                        return Err(FsError::Io);
                    }
                    remaining = &remaining[written..];
                }
                vfs.set_mode("/", path, false, permissions)?;
            }
            SYMLINK => {
                let target = core::str::from_utf8(data)
                    .ok()
                    .filter(|target| !target.is_empty() && !target.contains('\0'))
                    .ok_or(FsError::InvalidInput)?;
                vfs.symlink("/", target, path)?;
            }
            _ => return Err(FsError::Unsupported),
        }
        vfs.init_owner("/", path, false, uid, gid)?;
    }
    Err(FsError::Corrupted)
}

fn aligned(offset: usize) -> Result<usize, FsError> {
    offset.checked_next_multiple_of(4).ok_or(FsError::Corrupted)
}

fn ensure_directory(vfs: &Vfs, path: &str, mode: u16) -> Result<(), FsError> {
    match vfs.stat("/", path, false) {
        Ok(meta) if meta.kind == NodeKind::Directory => Ok(()),
        Ok(_) => Err(FsError::InvalidInput),
        Err(FsError::NotFound) => vfs.mkdir("/", path, mode).map(|_| ()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{FsClock, TmpFs};
    use alloc::{format, sync::Arc, vec::Vec};

    fn root() -> Vfs {
        Vfs::new(Arc::new(TmpFs::with_clock(1, FsClock::default())))
    }

    fn entry(archive: &mut Vec<u8>, name: &str, mode: u32, data: &[u8]) {
        archive.extend_from_slice(b"070701");
        for field in [
            1,
            mode,
            21,
            34,
            1,
            0,
            data.len() as u32,
            0,
            0,
            0,
            0,
            name.len() as u32 + 1,
            0,
        ] {
            archive.extend_from_slice(format!("{field:08x}").as_bytes());
        }
        archive.extend_from_slice(name.as_bytes());
        archive.push(0);
        archive.resize(aligned(archive.len()).unwrap(), 0);
        archive.extend_from_slice(data);
        archive.resize(aligned(archive.len()).unwrap(), 0);
    }

    #[test]
    fn unpacks_files_directories_and_links() {
        let mut archive = Vec::new();
        entry(&mut archive, ".", DIRECTORY | 0o755, b"");
        entry(&mut archive, "sbin/init", REGULAR | 0o755, b"elf");
        entry(&mut archive, "/sbin", DIRECTORY | 0o750, b"");
        entry(&mut archive, "./etc/config", REGULAR | 0o644, b"config\n");
        entry(&mut archive, "link", SYMLINK | 0o777, b"sbin/init");
        entry(&mut archive, "TRAILER!!!", 0, b"");
        archive.extend_from_slice(&[0; 64]);
        let vfs = root();
        unpack_newc_cpio(&vfs, &archive).unwrap();
        for (path, kind, mode) in [
            ("/sbin", NodeKind::Directory, 0o750),
            ("/sbin/init", NodeKind::RegularFile, 0o755),
            ("/etc/config", NodeKind::RegularFile, 0o644),
            ("/link", NodeKind::Symlink, 0o777),
        ] {
            let meta = vfs.stat("/", path, false).unwrap();
            assert_eq!(
                (meta.kind, meta.mode & 0o7777, meta.uid, meta.gid),
                (kind, mode, 21, 34)
            );
        }
        assert_eq!(vfs.readlink("/", "/link").unwrap(), "sbin/init");
        for (path, expected) in [("/link", &b"elf"[..]), ("/etc/config", &b"config\n"[..])] {
            let file = vfs.open("/", path, OpenFlags::RDONLY, 0).unwrap();
            let mut bytes = [0; 16];
            let len = file.read(&mut bytes).unwrap();
            assert_eq!(&bytes[..len], expected);
        }
    }

    #[test]
    fn rejects_invalid_entries() {
        let mut archive = Vec::new();
        entry(&mut archive, "a/../b", REGULAR | 0o644, b"x");
        assert_eq!(
            unpack_newc_cpio(&root(), &archive),
            Err(FsError::InvalidInput)
        );
        assert_eq!(
            unpack_newc_cpio(&root(), &archive[..109]),
            Err(FsError::Corrupted)
        );
        assert_eq!(
            unpack_newc_cpio(&root(), &archive[..archive.len() - 1]),
            Err(FsError::Corrupted)
        );
        for offset in [0, 6, HEADER_SIZE + "a/../b".len()] {
            let mut damaged = archive.clone();
            damaged[offset] = b'z';
            assert_eq!(unpack_newc_cpio(&root(), &damaged), Err(FsError::Corrupted));
        }
    }
}
