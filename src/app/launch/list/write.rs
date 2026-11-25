//! Writing and sweeping the list file: the lists folder in the cache
//! folder, the last check of every name ([eligible]), the private file
//! and its guard ([ListFile]), and the startup sweep ([sweep_lists]).

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::app::ctx::Ctx;
use crate::deepsec::{list_file_name, parse_list_file_name};
use crate::privfile::{owned_private, try_lock};

/// The folder of the list files inside the cache folder.
pub const LISTS: &str = "lists";

/// A list file this process wrote; removed when the last owner drops it
/// (the launch plan, which lives until the child has exited or the start
/// failed). Holds the file open with an exclusive `flock`, so the startup
/// sweep of another copy of the tool never removes it while it is in use.
#[derive(Debug)]
pub struct ListFile {
    /// The resolved path (the one passed as `--files-from`).
    pub path: PathBuf,
    /// Names the last check left out ([eligible]); shown after the start.
    pub left_out: usize,
    _lock: std::fs::File,
    /// The lists folder the file was made in, open, and the file's name
    /// and (device, inode) there: the removal touches only that entry.
    dir: std::fs::File,
    name: std::ffi::CString,
    id: (u64, u64),
}

impl Drop for ListFile {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: stat is plain data; all-zero is a valid value that
        // fstatat overwrites.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir is an open descriptor this guard owns; name is
        // NUL-terminated and outlives the call; st is a valid out pointer.
        let r = unsafe {
            libc::fstatat(
                self.dir.as_raw_fd(),
                self.name.as_ptr(),
                &mut st,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if r == 0 && (st.st_dev as u64, st.st_ino as u64) == self.id {
            // SAFETY: as above; unlinkat removes the one entry by name in
            // the folder this guard holds open.
            unsafe {
                libc::unlinkat(self.dir.as_raw_fd(), self.name.as_ptr(), 0);
            }
        }
    }
}

/// The lists folder, resolved: `<cache>/lists` with the cache folder
/// resolved once through a link, both checked (see [checked_lists_dir])
/// and made when missing. The one resolution the list name, the write and
/// the removal use (the startup sweep resolves the same way).
pub fn lists_dir(ctx: &Ctx) -> Result<PathBuf, String> {
    let lists = ctx.cache_dir()?.join(LISTS);
    match checked_lists_dir(&lists, true) {
        Ok(Some(d)) => Ok(d),
        Ok(None) => Err(format!("{} could not be made", lists.display())),
        Err(e) => Err(e.to_string()),
    }
}

/// A fresh path for a list file of recipe: `<lists>/<name>` in the
/// resolved lists folder ([lists_dir], made when missing), the name from
/// [crate::deepsec::list_file_name]. The file is not created.
pub fn new_list_path(ctx: &Ctx, recipe: &str) -> Result<PathBuf, String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = list_file_name(
        recipe,
        std::process::id(),
        stamp,
        SEQ.fetch_add(1, Ordering::SeqCst),
    );
    Ok(lists_dir(ctx)?.join(name))
}

/// The names that are, now, plain files inside root reached without a
/// symbolic link: every part a plain name (no `..`, no `.`, not absolute,
/// not empty), each folder opened with O_NOFOLLOW from the one before, the
/// last a regular file of at most [crate::workspace::DEFAULT_MAX_FILE_BYTES]
/// (opened non-blocking, never read; type and size from the open file).
/// Returns them in order and how many were left out.
/// The root is opened once, as a folder, non-blocking: a root replaced by
/// a FIFO or a file since the background check leaves every name out at
/// once instead of waiting.
pub fn eligible(root: &Path, names: &[Vec<u8>]) -> (Vec<Vec<u8>>, usize) {
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(root);
    let Ok(dir) = dir else {
        return (Vec::new(), names.len());
    };
    let mut out = Vec::new();
    let mut left_out = 0;
    for n in names {
        if plain_file_under(&dir, n) {
            out.push(n.clone());
        } else {
            left_out += 1;
        }
    }
    (out, left_out)
}

fn plain_file_under(root: &std::fs::File, name: &[u8]) -> bool {
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    let parts: Vec<&[u8]> = name.split(|b| *b == b'/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == b"." || *p == b".." || p.contains(&0))
    {
        return false;
    }
    let Ok(dir) = root.try_clone() else {
        return false;
    };
    let mut fd: OwnedFd = dir.into();
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        let Ok(c) = std::ffi::CString::new(*part) else {
            return false;
        };
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | libc::O_NONBLOCK
            | if last { 0 } else { libc::O_DIRECTORY };
        // SAFETY: openat reads the NUL-terminated name, which outlives the
        // call; fd is an open descriptor this function owns.
        let next = unsafe { libc::openat(fd.as_raw_fd(), c.as_ptr(), flags) };
        if next < 0 {
            return false;
        }
        // SAFETY: next is a descriptor openat just returned, owned by
        // nobody else.
        fd = unsafe { OwnedFd::from_raw_fd(next) };
    }
    // Judged on the open file, not by name: a regular file within the
    // size limit of the content check.
    let f = std::fs::File::from(fd);
    f.metadata().is_ok_and(|m| {
        m.file_type().is_file() && m.len() <= crate::workspace::DEFAULT_MAX_FILE_BYTES
    })
}

/// The lists folder (`<cache>/lists`), checked the same way for the write
/// (create: the cache folder and the lists folder are made, 0700, when
/// missing) and for the startup sweep (nothing is made; Ok(None) when
/// either is missing). The cache folder must be an absolute path; it is
/// resolved once (a link to this user's own folder, as home-manager or
/// stow make, is used as that folder) and the resolved folder must be this
/// user's and not writable by others, checked before the lists folder is
/// made in it. The lists folder must be a folder of this user, not a link,
/// not writable by others (the write also takes away any access of others).
/// Returns the resolved lists folder. The folders above the cache folder
/// are not checked.
fn checked_lists_dir(lists: &Path, create: bool) -> std::io::Result<Option<PathBuf>> {
    let Some(cache) = lists.parent().filter(|c| c.is_absolute()) else {
        return Err(std::io::Error::other(format!(
            "the cache folder of {} is not an absolute path",
            lists.display()
        )));
    };
    if create {
        crate::privfile::create_private_dir(cache)?;
    }
    let cache = match std::fs::canonicalize(cache) {
        Ok(c) => c,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    owned_private(&cache, &std::fs::metadata(&cache)?)?;
    let dir = cache.join(lists.file_name().unwrap_or_else(|| LISTS.as_ref()));
    if create {
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    let m = match std::fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    owned_private(&dir, &m)?;
    if create && m.mode() & 0o077 != 0 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(Some(dir))
}

/// One name per line, a newline after each (deepsec splits on newlines
/// and skips the empty last piece). `dir` is the resolved lists folder
/// ([lists_dir]) and `path` a name in it. The folder is opened once (not
/// through a link) and checked on the open folder; the file is created in
/// it exclusively, 0600, never through a symlink, and locked while the
/// guard lives; the guard removes it from that same open folder.
pub(super) fn write_list(dir: &Path, path: &Path, names: &[Vec<u8>]) -> std::io::Result<ListFile> {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    if path.parent() != Some(dir) {
        return Err(std::io::Error::other(format!(
            "the list file is not in {}",
            dir.display()
        )));
    }
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the list file has no name"))?;
    let name = std::ffi::CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::other("the list file name holds a NUL byte"))?;
    let dir_f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    owned_private(dir, &dir_f.metadata()?)?;
    // SAFETY: openat reads the NUL-terminated name, which outlives the
    // call; dir_f is an open folder descriptor; the mode is passed as the
    // variadic argument O_CREAT needs.
    let fd = unsafe {
        libc::openat(
            dir_f.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fd is a descriptor openat just returned, owned by nobody else.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let m = f.metadata()?;
    let lock = f.try_clone()?;
    let guard = ListFile {
        path: path.to_path_buf(),
        left_out: 0,
        _lock: lock,
        dir: dir_f,
        name,
        id: (m.dev(), m.ino()),
    };
    if !try_lock(&guard._lock) {
        return Err(std::io::Error::other(
            "the new list file is locked by someone else",
        ));
    }
    let mut text = Vec::new();
    for n in names {
        text.extend_from_slice(n);
        text.push(b'\n');
    }
    f.write_all(&text)?;
    f.sync_all()?;
    Ok(guard)
}

/// Whether a process with this id exists (any user, any name). EPERM means
/// it exists but is another user's.
fn process_exists(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: kill with signal 0 only checks for the process; nothing is sent.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// At start: remove list files a crashed copy of the tool left behind.
/// Only names [crate::deepsec::parse_list_file_name] accepts, only regular
/// files of this user (never through a symlink), only when no process with
/// the writer's id exists (whatever its name: a renamed or unreadable
/// process counts as alive) and nobody holds the file's lock.
/// Returns how many were removed.
pub fn sweep_lists(cache: &Path) -> usize {
    // The checks of the write ([checked_lists_dir]), without making
    // anything.
    let Ok(Some(dir)) = checked_lists_dir(&cache.join(LISTS), false) else {
        return 0;
    };
    // SAFETY: geteuid has no failure mode.
    let me = unsafe { libc::geteuid() };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some((_, pid)) = name.to_str().and_then(parse_list_file_name) else {
            continue;
        };
        if pid == std::process::id() || process_exists(pid) {
            continue;
        }
        let path = e.path();
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)
        else {
            continue;
        };
        let Ok(m) = f.metadata() else {
            continue;
        };
        if !m.file_type().is_file() || m.uid() != me || !try_lock(&f) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
