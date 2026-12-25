//! 1-Pass streaming copy + simultaneous hash (`xxh64` / `crc32` / `sha256`) with atomic `.tmp` rename.
use crc32fast::Hasher as Crc32Hasher;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use xxhash_rust::xxh64::Xxh64;

const BUF_SIZE: usize = 1024 * 1024; // 1 MB streaming buffer

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashKind {
    None,
    Crc32,
    XxHash64,
    Sha256,
}

#[derive(Clone, Default)]
pub struct CopyControl {
    pub paused: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
}

enum MultiHasher {
    None,
    Crc32(Crc32Hasher),
    Xxh64(Xxh64),
    Sha256(Sha256),
}

impl MultiHasher {
    fn new(kind: HashKind) -> Self {
        match kind {
            HashKind::None => Self::None,
            HashKind::Crc32 => Self::Crc32(Crc32Hasher::new()),
            HashKind::XxHash64 => Self::Xxh64(Xxh64::new(0)),
            HashKind::Sha256 => Self::Sha256(Sha256::new()),
        }
    }
    fn update(&mut self, data: &[u8]) {
        match self {
            Self::None => {}
            Self::Crc32(h) => h.update(data),
            Self::Xxh64(h) => h.update(data),
            Self::Sha256(h) => h.update(data),
        }
    }
    fn finish(self) -> String {
        match self {
            Self::None => String::new(),
            Self::Crc32(h) => format!("{:08x}", h.finalize()),
            Self::Xxh64(h) => format!("{:016x}", h.digest()),
            Self::Sha256(h) => format!("{:x}", h.finalize()),
        }
    }
}

pub fn to_long_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy().replace('/', "\\");
        if s.starts_with(r"\\?\") {
            return PathBuf::from(s);
        }
        if let Some(rest) = s.strip_prefix(r"\\") {
            return PathBuf::from(format!(r"\\?\UNC\{rest}"));
        }
        if s.len() >= 2 && s.as_bytes()[1] == b':' {
            return PathBuf::from(format!(r"\\?\{s}"));
        }
        PathBuf::from(s)
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Copy `src` -> `dst` atomically via `.tmp` while computing `hash_kind` in a single read pass.
pub fn copy_one_pass(
    src: &Path,
    dst: &Path,
    hash_kind: HashKind,
    ctrl: Option<&CopyControl>,
    done_bytes: Option<&AtomicU64>,
) -> Result<(u64, String), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let tmp = PathBuf::from(format!("{}.trender_tmp", dst.display()));
    let mut reader = File::open(to_long_path(src)).map_err(|e| format!("open src failed: {e}"))?;
    let mut writer = File::create(to_long_path(&tmp)).map_err(|e| format!("create tmp failed: {e}"))?;

    let mut hasher = MultiHasher::new(hash_kind);
    let mut buf = vec![0u8; BUF_SIZE];
    let mut total: u64 = 0;

    loop {
        if let Some(c) = ctrl {
            while c.paused.load(Ordering::Relaxed) && !c.stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if c.stop.load(Ordering::Relaxed) {
                drop(writer);
                let _ = fs::remove_file(to_long_path(&tmp));
                return Err("Stopped by user".into());
            }
        }
        let n = reader.read(&mut buf).map_err(|e| format!("read failed: {e}"))?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n]).map_err(|e| format!("write failed: {e}"))?;
        hasher.update(&buf[..n]);
        total += n as u64;
        if let Some(acc) = done_bytes {
            acc.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
    writer.flush().map_err(|e| format!("flush failed: {e}"))?;
    drop(writer);
    fs::rename(to_long_path(&tmp), to_long_path(dst)).map_err(|e| format!("rename failed: {e}"))?;
    Ok((total, hasher.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_hashes_in_one_pass() {
        let dir = std::env::temp_dir().join(format!("rp_copy_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.bin");
        let dst = dir.join("sub").join("b.bin");
        fs::write(&src, b"render-plus-1pass-hash").unwrap();
        let (bytes, digest) = copy_one_pass(&src, &dst, HashKind::XxHash64, None, None).unwrap();
        assert_eq!(bytes, 22);
        assert_eq!(digest.len(), 16);
        assert_eq!(fs::read(&dst).unwrap(), b"render-plus-1pass-hash");
        let _ = fs::remove_dir_all(dir);
    }
}
