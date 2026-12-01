//! fork/dup 共享打开文件描述，统一封装 VFS 文件/目录与管道/控制台。
use super::{
    error::*,
    files::{Info, ProgramFiles},
};
use crate::fs::{FsError, NodeKind, OpenFileDescription, OpenFlags, SeekFrom};
use alloc::{
    collections::{BTreeMap, VecDeque},
    rc::Rc,
    sync::Arc,
};
use core::cell::{Cell, RefCell};

pub const CLOEXEC: usize = 0x80000;
pub const NONBLOCK: usize = 0x800;
pub(super) const FD_LIMIT: usize = 1024;
pub const PIPE_BUF: usize = 4096;

const O_ACCMODE: usize = 0o3;
const O_WRONLY: usize = 0o1;
const O_RDWR: usize = 0o2;
const O_CREAT: usize = 0o100;
const O_EXCL: usize = 0o200;
const O_TRUNC: usize = 0o1000;
const O_APPEND: usize = 0o2000;
const O_DIRECTORY: usize = 0o200000;
const O_NOFOLLOW: usize = 0o400000;

struct Pipe {
    bytes: VecDeque<u8>,
    reader: bool,
    writer: bool,
}

enum Kind {
    Input(Cell<Option<u8>>),
    Console,
    Vfs {
        desc: Arc<OpenFileDescription>,
        dir_pos: Cell<usize>,
    },
    ReadPipe(Rc<RefCell<Pipe>>),
    WritePipe(Rc<RefCell<Pipe>>),
}

pub struct OpenFile {
    kind: Kind,
    info: Info,
    flags: Cell<usize>,
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        match &self.kind {
            Kind::ReadPipe(p) => p.borrow_mut().reader = false,
            Kind::WritePipe(p) => p.borrow_mut().writer = false,
            _ => {}
        }
    }
}

impl OpenFile {
    pub fn is_console_input(&self) -> bool {
        matches!(self.kind, Kind::Input(_))
    }

    pub fn pipe_space(&self) -> Option<Result<usize>> {
        let Kind::WritePipe(pipe) = &self.kind else {
            return None;
        };
        let p = pipe.borrow();
        Some(if p.reader {
            Ok(PIPE_BUF - p.bytes.len())
        } else {
            Err(EPIPE)
        })
    }

    pub fn poll_events(&self, requested: i16) -> i16 {
        use super::poll::{ERR, HUP, IN, OUT, RDNORM, WRNORM};
        let (read, write) = (IN | RDNORM, OUT | WRNORM);
        let available = match &self.kind {
            Kind::Input(_) if requested & read != 0 && self.read_ready() => read,
            Kind::Input(_) => 0,
            Kind::Console => write,
            Kind::Vfs { .. } => read | write,
            Kind::ReadPipe(pipe) => {
                let p = pipe.borrow();
                (if p.bytes.is_empty() { 0 } else { read }) | (if p.writer { 0 } else { HUP })
            }
            Kind::WritePipe(pipe) => {
                let p = pipe.borrow();
                (if p.bytes.len() < PIPE_BUF { write } else { 0 })
                    | (if p.reader { 0 } else { ERR })
            }
        };
        available & (requested | HUP | ERR)
    }

    fn new(kind: Kind, mode: u32, flags: usize) -> Rc<Self> {
        Rc::new(Self {
            kind,
            info: Info {
                mode,
                nlink: 1,
                blksize: 4096,
                ..Info::default()
            },
            flags: Cell::new(flags),
        })
    }

    pub fn stat(&self) -> Result<Info> {
        match &self.kind {
            Kind::Vfs { desc, .. } => desc.stat().map(Info::from_vfs).map_err(FsError::to_errno),
            _ => Ok(self.info),
        }
    }

    pub fn is_read_only(&self) -> bool {
        match &self.kind {
            Kind::Vfs { desc, .. } => desc.is_read_only() && desc.kind() != NodeKind::CharDevice,
            _ => false,
        }
    }

    pub fn path(&self) -> Result<&str> {
        match &self.kind {
            Kind::Vfs { desc, .. } if desc.kind() == NodeKind::Directory => Ok(desc.abs_path()),
            _ => Err(ENOTDIR),
        }
    }

    pub fn flags(&self) -> usize {
        self.flags.get()
    }

    pub fn set_flags(&self, flags: usize) {
        self.flags
            .set((self.flags.get() & !NONBLOCK) | (flags & NONBLOCK));
    }

    pub fn pipe_read_len(&self) -> Option<usize> {
        let Kind::ReadPipe(pipe) = &self.kind else {
            return None;
        };
        Some(pipe.borrow().bytes.len())
    }

    pub fn read_ready(&self) -> bool {
        match &self.kind {
            Kind::Input(next) => {
                if next.get().is_none() {
                    next.set(crate::hal::console_try_read());
                }
                next.get().is_some()
            }
            Kind::ReadPipe(p) => {
                let p = p.borrow();
                !p.bytes.is_empty() || !p.writer
            }
            _ => true,
        }
    }

    pub fn read(&self, dst: &mut [u8]) -> Result<usize> {
        match &self.kind {
            Kind::Input(next) => {
                let mut n = 0;
                for out in dst.iter_mut() {
                    let Some(byte) = next.take().or_else(crate::hal::console_try_read) else {
                        break;
                    };
                    *out = if byte == b'\r' { b'\n' } else { byte };
                    n += 1;
                    if *out == b'\n' {
                        break;
                    }
                }
                if n == 0 && !dst.is_empty() {
                    Err(EAGAIN)
                } else {
                    Ok(n)
                }
            }
            Kind::Vfs { desc, .. } => desc.read(dst).map_err(FsError::to_errno),
            Kind::ReadPipe(p) => {
                let mut p = p.borrow_mut();
                if p.bytes.is_empty() && p.writer && !dst.is_empty() {
                    return Err(EAGAIN);
                }
                let n = dst.len().min(p.bytes.len());
                for (out, byte) in dst[..n].iter_mut().zip(p.bytes.drain(..n)) {
                    *out = byte;
                }
                Ok(n)
            }
            _ => Err(EBADF),
        }
    }

    pub fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize> {
        match &self.kind {
            Kind::Vfs { desc, .. } => desc.read_at(offset, dst).map_err(FsError::to_errno),
            _ => Err(EACCES),
        }
    }

    pub fn write(&self, data: &[u8]) -> Result<usize> {
        match &self.kind {
            Kind::Console => {
                crate::hal::console_write_bytes(data);
                Ok(data.len())
            }
            Kind::Vfs { desc, .. } => desc.write(data).map_err(FsError::to_errno),
            Kind::WritePipe(p) => {
                let mut p = p.borrow_mut();
                if !p.reader && !data.is_empty() {
                    return Err(EPIPE);
                }
                let n = (PIPE_BUF - p.bytes.len()).min(data.len());
                if n == 0 && !data.is_empty() {
                    return Err(EAGAIN);
                }
                p.bytes.extend(&data[..n]);
                Ok(n)
            }
            _ => Err(EBADF),
        }
    }

    pub fn seek(&self, offset: i64, whence: usize) -> Result<usize> {
        let Kind::Vfs { desc, dir_pos } = &self.kind else {
            return Err(ESPIPE);
        };
        if desc.kind() == NodeKind::Directory {
            if whence == 0 && offset == 0 {
                dir_pos.set(0);
                return Ok(0);
            }
            return Err(EINVAL);
        }
        let pos = match whence {
            0 => SeekFrom::Start(u64::try_from(offset).map_err(|_| EINVAL)?),
            1 => SeekFrom::Current(offset),
            2 => SeekFrom::End(offset),
            _ => return Err(EINVAL),
        };
        let next = desc.seek(pos).map_err(FsError::to_errno)?;
        usize::try_from(next).map_err(|_| EINVAL)
    }

    pub fn read_dir_into(&self, dst: &mut [u8]) -> Result<usize> {
        let Kind::Vfs { desc, dir_pos } = &self.kind else {
            return Err(ENOTDIR);
        };
        if desc.kind() != NodeKind::Directory {
            return Err(ENOTDIR);
        }
        let entries = desc.read_dir().map_err(FsError::to_errno)?;
        let mut idx = dir_pos.get();
        let mut written = 0usize;
        while idx < entries.len() {
            let entry = &entries[idx];
            let name = entry.name.as_bytes();
            let reclen = (19 + name.len() + 1).next_multiple_of(8);
            if written + reclen > dst.len() {
                if written == 0 {
                    return Err(EINVAL);
                }
                break;
            }
            let d_type: u8 = match entry.kind {
                NodeKind::Fifo => 1,
                NodeKind::CharDevice => 2,
                NodeKind::Directory => 4,
                NodeKind::BlockDevice => 6,
                NodeKind::RegularFile => 8,
                NodeKind::Symlink => 10,
                NodeKind::Socket => 12,
            };
            let slot = &mut dst[written..written + reclen];
            slot.fill(0);
            slot[0..8].copy_from_slice(&entry.ino.to_le_bytes());
            slot[8..16].copy_from_slice(&((idx + 1) as i64).to_le_bytes());
            slot[16..18].copy_from_slice(&(reclen as u16).to_le_bytes());
            slot[18] = d_type;
            slot[19..19 + name.len()].copy_from_slice(name);
            written += reclen;
            idx += 1;
        }
        dir_pos.set(idx);
        Ok(written)
    }

    pub fn truncate(&self, size: u64) -> Result<()> {
        match &self.kind {
            Kind::Vfs { desc, .. } => desc.truncate(size).map_err(FsError::to_errno),
            _ => Err(EINVAL),
        }
    }

    pub fn sync(&self) -> Result<()> {
        match &self.kind {
            Kind::Vfs { desc, .. } => desc.sync().map_err(FsError::to_errno),
            _ => Ok(()),
        }
    }
}

fn to_vfs_open_flags(flags: usize) -> Result<OpenFlags> {
    let mut out = match flags & O_ACCMODE {
        0 => OpenFlags::RDONLY,
        O_WRONLY => OpenFlags::WRONLY,
        O_RDWR => OpenFlags::RDWR,
        _ => return Err(EINVAL),
    };
    if flags & O_CREAT != 0 {
        out |= OpenFlags::CREAT;
    }
    if flags & O_EXCL != 0 {
        out |= OpenFlags::EXCL;
    }
    if flags & O_TRUNC != 0 {
        out |= OpenFlags::TRUNC;
    }
    if flags & O_APPEND != 0 {
        out |= OpenFlags::APPEND;
    }
    if flags & O_DIRECTORY != 0 {
        out |= OpenFlags::DIRECTORY;
    }
    if flags & O_NOFOLLOW != 0 {
        out |= OpenFlags::NOFOLLOW;
    }
    if flags & CLOEXEC != 0 {
        out |= OpenFlags::CLOEXEC;
    }
    Ok(out)
}

#[derive(Clone)]
pub struct Fds(BTreeMap<usize, (Rc<OpenFile>, bool)>);

impl Fds {
    pub fn stdio() -> Self {
        let mut fds = Self(BTreeMap::new());
        let out = OpenFile::new(Kind::Console, 0o020222, 1);
        fds.0.insert(
            0,
            (
                OpenFile::new(Kind::Input(Cell::new(None)), 0o020444, 0),
                false,
            ),
        );
        fds.0.insert(1, (out.clone(), false));
        fds.0.insert(2, (out, false));
        fds
    }

    fn add(&mut self, file: Rc<OpenFile>, from: usize, cloexec: bool) -> Result<usize> {
        let fd = (from..FD_LIMIT)
            .find(|i| !self.0.contains_key(i))
            .ok_or(EMFILE)?;
        self.0.insert(fd, (file, cloexec));
        Ok(fd)
    }

    pub fn get(&self, n: usize) -> Result<&Rc<OpenFile>> {
        Ok(&self.0.get(&n).ok_or(EBADF)?.0)
    }

    pub fn close(&mut self, n: usize) -> Result<()> {
        self.0.remove(&n).map(|_| ()).ok_or(EBADF)
    }

    pub fn on_exec(&mut self) {
        self.0.retain(|_, (_, flag)| !*flag);
    }

    pub fn dup(&mut self, old: usize, from: usize, cloexec: bool) -> Result<usize> {
        if from >= FD_LIMIT {
            return Err(EINVAL);
        }
        self.add(self.get(old)?.clone(), from, cloexec)
    }

    pub fn dup3(&mut self, old: usize, new: usize, flags: usize) -> Result<usize> {
        if old == new || flags & !CLOEXEC != 0 {
            return Err(EINVAL);
        }
        if new >= FD_LIMIT {
            return Err(EBADF);
        }
        self.0.insert(new, (self.get(old)?.clone(), flags != 0));
        Ok(new)
    }

    pub fn fcntl(&mut self, fd: usize, cmd: usize, arg: usize) -> Result<usize> {
        let (file, close) = self.0.get_mut(&fd).ok_or(EBADF)?;
        match cmd {
            0 | 1030 => self.dup(fd, arg, cmd == 1030),
            1 => Ok(usize::from(*close)),
            2 => {
                *close = arg & 1 != 0;
                Ok(0)
            }
            3 => Ok(file.flags()),
            4 => {
                file.set_flags(arg);
                Ok(0)
            }
            _ => Err(EINVAL),
        }
    }

    pub fn pipe(&mut self, flags: usize) -> Result<[i32; 2]> {
        if flags & !(CLOEXEC | NONBLOCK) != 0 {
            return Err(EINVAL);
        }
        let mut bytes = VecDeque::new();
        bytes.try_reserve_exact(PIPE_BUF).map_err(|_| ENOMEM)?;
        let shared = Rc::new(RefCell::new(Pipe {
            bytes,
            reader: true,
            writer: true,
        }));
        let r = self.add(
            OpenFile::new(Kind::ReadPipe(shared.clone()), 0o010400, flags & NONBLOCK),
            0,
            flags & CLOEXEC != 0,
        )?;
        match self.add(
            OpenFile::new(Kind::WritePipe(shared), 0o010200, 1 | (flags & NONBLOCK)),
            0,
            flags & CLOEXEC != 0,
        ) {
            Ok(w) => Ok([r as i32, w as i32]),
            Err(e) => {
                self.close(r)?;
                Err(e)
            }
        }
    }

    pub fn open(
        &mut self,
        fs: &dyn ProgramFiles,
        path: &str,
        flags: usize,
        mode: usize,
    ) -> Result<usize> {
        let vfs_flags = to_vfs_open_flags(flags)?;
        let desc = fs.open_vfs(path, vfs_flags, (mode & 0o7777) as u16)?;
        let info = desc.stat().map(Info::from_vfs).map_err(FsError::to_errno)?;
        self.add(
            Rc::new(OpenFile {
                kind: Kind::Vfs {
                    desc,
                    dir_pos: Cell::new(0),
                },
                info,
                flags: Cell::new(flags & !CLOEXEC),
            }),
            0,
            flags & CLOEXEC != 0,
        )
    }
}
