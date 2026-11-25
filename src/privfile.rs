//! Private, locked, atomically replaced files in the tool's own folders:
//! the one way the presets store (`crate::presets`), the trust store
//! (`crate::trust`) and the run lock (`crate::app::launch::RunLock`) lock,
//! read and write. No UI; errors are plain `io::Error`s that each store
//! turns into its own error type.
//!
//! - [create_private_dir]: the folder and its parents, mode 0700 when created.
//! - [lock]: an exclusive `flock` on a lock file in a folder (created 0600,
//!   never through a symbolic link), waited for at most a bound; the lock
//!   file stays in place (removing it would let two writers lock two
//!   different files).
//! - [read_private]: a file read without following a final symbolic link,
//!   without blocking on a FIFO or a device, and up to a size bound.
//! - [write_private_atomic]: a fresh temp file (0600, exclusive, no link
//!   followed) in the same folder, synced, renamed over the target, and the
//!   folder synced.
//! - [owned_private] and [try_lock]: the folder check and the lock without
//!   waiting that the list files of a change check use
//!   (`crate::app::launch::list`).

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Create dir and its parents; the ones created get mode 0700.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Why [lock] gave no lock.
#[derive(Debug)]
pub enum LockError {
    /// Another open file held it for longer than the wait.
    Busy,
    /// The folder or the lock file could not be made, opened or locked;
    /// the operation names what failed.
    Io(&'static str, io::Error),
}

/// An exclusive flock on dir/name (created 0600 with dir, never through a
/// symbolic link), tried without blocking until wait has passed (zero: one
/// try). The lock lasts as long as the returned file is open.
pub fn lock(dir: &Path, name: &str, wait: Duration) -> Result<fs::File, LockError> {
    create_private_dir(dir).map_err(|e| LockError::Io("create directory", e))?;
    let path = dir.join(name);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| LockError::Io("open lock file", e))?;
    let deadline = Instant::now() + wait;
    loop {
        // SAFETY: flock on a file descriptor this function owns; no memory
        // is passed.
        let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if r == 0 {
            return Ok(file);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(code) if code == libc::EWOULDBLOCK => {
                if Instant::now() >= deadline {
                    return Err(LockError::Busy);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => return Err(LockError::Io("lock", e)),
        }
    }
}

/// The bytes of path, or None when it does not exist. Refuses (an
/// `InvalidData` error) a final symbolic link, anything that is not a
/// regular file (opened non-blocking, so a FIFO never hangs) and a file
/// over max bytes.
pub fn read_private(path: &Path, max: u64) -> io::Result<Option<Vec<u8>>> {
    read_bounded(path, max, libc::O_NOFOLLOW)
}

/// The bytes of a regular file reached through any links (a user's config
/// file may be one), opened non-blocking (a FIFO or a device never hangs,
/// it is refused) and read up to max bytes (an `InvalidData` error above).
/// A missing file is a `NotFound` error.
pub fn read_regular(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    read_bounded(path, max, 0)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
}

fn read_bounded(path: &Path, max: u64, extra: libc::c_int) -> io::Result<Option<Vec<u8>>> {
    let mut f = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(extra | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "it is a symbolic link",
            ));
        }
        Err(e) => return Err(e),
    };
    let md = f.metadata()?;
    if !md.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "it is not a regular file",
        ));
    }
    let mut buf = Vec::new();
    Read::take(&mut f, max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("it is larger than {max} bytes"),
        ));
    }
    Ok(Some(buf))
}

/// A folder this user owns that nobody else can write to and that is not
/// a symbolic link; `m` is its metadata (taken without following a link,
/// or from the open folder).
pub fn owned_private(dir: &Path, m: &std::fs::Metadata) -> std::io::Result<()> {
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    if !m.is_dir() || m.uid() != me {
        return Err(std::io::Error::other(format!(
            "{} is not a folder of this user",
            dir.display()
        )));
    }
    if m.mode() & 0o022 != 0 {
        return Err(std::io::Error::other(format!(
            "{} can be written by other users",
            dir.display()
        )));
    }
    Ok(())
}

/// An exclusive flock on f without waiting; false when another open file
/// holds one.
pub fn try_lock(f: &std::fs::File) -> bool {
    loop {
        // SAFETY: flock on a descriptor f owns; no memory is passed.
        let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if r == 0 {
            return true;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return false;
        }
    }
}

/// Replace path (in dir) with bytes atomically: a temp file named
/// `.<file name>.tmp-<pid>-<n>` created exclusively with mode 0600 and
/// without following a link, written and synced, renamed over path; then
/// dir is synced. The temp file is removed when a step fails. The error
/// names the step.
pub fn write_private_atomic(
    dir: &Path,
    path: &Path,
    bytes: &[u8],
) -> Result<(), (&'static str, io::Error)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    create_private_dir(dir).map_err(|e| ("create directory", e))?;
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)
            .map_err(|e| ("create", e))?;
        file.write_all(bytes).map_err(|e| ("write", e))?;
        file.sync_all().map_err(|e| ("sync", e))?;
        drop(file);
        fs::rename(&tmp, path).map_err(|e| ("rename into place", e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    fs::File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| ("sync directory", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The shared helper: a final symbolic link and a FIFO are refused, not
    // followed or waited on; a missing file is None; the bound holds.
    #[test]
    fn read_private_refuses_links_fifos_and_big_files() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert!(read_private(&d.join("none"), 10).unwrap().is_none());
        fs::write(d.join("f"), "12345").unwrap();
        assert_eq!(read_private(&d.join("f"), 5).unwrap().unwrap(), b"12345");
        assert!(read_private(&d.join("f"), 4).is_err());
        std::os::unix::fs::symlink(d.join("f"), d.join("l")).unwrap();
        assert!(read_private(&d.join("l"), 10).is_err());
        let c = std::ffi::CString::new(d.join("p").to_str().unwrap()).unwrap();
        // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(read_private(&d.join("p"), 10).is_err());
    }

    // Requirement: a file read on the interface thread (the
    // workspace config) follows links but never waits on a FIFO, and is
    // bounded.
    #[test]
    fn read_regular_follows_links_and_refuses_fifos_and_big_files() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        assert!(read_regular(&d.join("none"), 10).is_err());
        fs::write(d.join("f"), "12345").unwrap();
        std::os::unix::fs::symlink(d.join("f"), d.join("l")).unwrap();
        assert_eq!(read_regular(&d.join("l"), 5).unwrap(), b"12345");
        assert!(read_regular(&d.join("f"), 4).is_err());
        let c = std::ffi::CString::new(d.join("p").to_str().unwrap()).unwrap();
        // SAFETY: mkfifo reads the NUL-terminated path, which outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert!(read_regular(&d.join("p"), 10).is_err());
    }

    // The shared helper: a lock file that is a symbolic link is refused.
    #[test]
    fn lock_does_not_follow_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        fs::write(d.join("target"), "").unwrap();
        std::os::unix::fs::symlink(d.join("target"), d.join(".lock")).unwrap();
        assert!(matches!(
            lock(d, ".lock", Duration::ZERO),
            Err(LockError::Io("open lock file", _))
        ));
    }
}
