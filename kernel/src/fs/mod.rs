//! 文件系统与统一 VFS 层（架构无关，严禁包含 `#[cfg(target_arch)]`）。

pub mod error;
pub mod ext4;

pub use error::FsError;
pub use ext4::{Ext4DirEntry, Ext4Fs, Ext4NodeKind, Ext4Stat, Ext4UnlinkOutcome, FsClock};
