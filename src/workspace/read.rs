//! Reading the data files of a workspace (records, project files, run records)
//! without trusting the data folder (audit 3):
//!
//! - Only regular files are read. A FIFO, socket or device is skipped with a
//!   warning; files are opened with `O_NONBLOCK`, so even a file swapped for a
//!   FIFO after the check cannot block the load.
//! - A file is opened by walking from an open descriptor of the data root,
//!   one path component at a time, with `openat`: `O_NOFOLLOW | O_DIRECTORY`
//!   for each folder, `O_NOFOLLOW | O_NONBLOCK` for the file, then `fstat`
//!   (review F16). No symbolic link below the data root is followed, so a
//!   folder swapped for a link while a read is going cannot lead outside.
//!   The data root itself may be reached through a link (the user chose it).
//! - A file larger than [`MAX_RECORD_BYTES`] (64 MiB) is skipped; the read
//!   itself stops after that many bytes, whatever the file claims.
//! - JSON nesting is limited to [`MAX_JSON_DEPTH`] (128) levels: serde_json's
//!   recursion limit, which turns deeper input into a parse error (a warning).
//! - Run ids taken from data must match [`is_valid_run_id`], project ids
//!   [`is_valid_project_id`](super::is_valid_project_id), before anything uses
//!   them; neither can then name another folder.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Largest data file the loaders read, in bytes (64 MiB).
pub const MAX_RECORD_BYTES: u64 = 64 * 1024 * 1024;
/// Deepest JSON nesting the loaders accept (serde_json's recursion limit).
pub const MAX_JSON_DEPTH: usize = 128;

/// Whether `id` has the shape of a run id that is safe to use as one path
/// segment: a letter or digit, then up to 249 letters, digits, `.`, `_` or
/// `-` (with `.json` that is the 255-byte file name limit). Covers the ids deepsec generates (`YYYYMMDDHHMMSS-<16 hex>`,
/// cli.mjs generateRunId) and refuses separators, `.`/`..`, spaces and
/// control characters (deepsec's assertSafeSegment refuses a subset).
pub fn is_valid_run_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 250
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Reads data files under one data root; see the module comment.
pub(crate) struct DataReader {
    root: PathBuf,
}

impl DataReader {
    pub(crate) fn new(data_root: &Path) -> Self {
        DataReader {
            root: data_root.to_path_buf(),
        }
    }

    /// The bytes of the regular file `path`, or the reason it was skipped (a
    /// warning text that does not repeat the path).
    pub(crate) fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        read_record(&self.root, path).map_err(|e| warning(&e))
    }
}

/// The warning text for a failed read_record.
fn warning(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ELOOP) => {
            "is (or is reached through) a symbolic link, which could lead outside the data folder; not followed"
                .to_string()
        }
        // A folder on the way that is a symlink (O_DIRECTORY | O_NOFOLLOW
        // gives ENOTDIR on Linux) or a file.
        Some(libc::ENOTDIR) => {
            "is reached through a symbolic link, which could lead outside the data folder, or a file where a folder should be; not followed"
                .to_string()
        }
        _ => match e.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::PermissionDenied
                if e.raw_os_error().is_none() =>
            {
                e.to_string()
            }
            _ => format!("cannot read: {e}"),
        },
    }
}

/// Opens the regular file `path` below the data root `root` without
/// following any symbolic link below the root (review F16): walks from an
/// open descriptor of `root` one component at a time with `openat`
/// (`O_NOFOLLOW | O_DIRECTORY` for folders, `O_NOFOLLOW | O_NONBLOCK` for the
/// file), then checks with `fstat` that it is a regular file of at most
/// [`MAX_RECORD_BYTES`].
///
/// `path` is either below `root` as given (or as resolved) or relative to
/// it; `..` is refused. A symbolic link on the way fails with ELOOP (or
/// ENOTDIR), a special file or an oversized one with InvalidData, a path
/// outside the root with PermissionDenied.
pub fn open_record(root: &Path, path: &Path) -> io::Result<(fs::File, fs::Metadata)> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Component;
    let rel = relative_to(root, path)?;
    let mut parts: Vec<&std::ffi::OsStr> = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(p) => parts.push(p),
            Component::CurDir => {}
            _ => return Err(outside()),
        }
    }
    let Some((file_name, dirs)) = parts.split_last() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "names the data folder itself, not a file",
        ));
    };
    let root_dir = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(root)?
    };
    let mut dir = OwnedFd::from(root_dir);
    let open_at =
        |dir: &OwnedFd, name: &std::ffi::OsStr, flags: libc::c_int| -> io::Result<OwnedFd> {
            let c = std::ffi::CString::new(name.as_encoded_bytes()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "path holds a NUL byte")
            })?;
            // SAFETY: openat with an open directory fd and a valid C string; the
            // returned fd, when not negative, is new and owned here.
            let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags | libc::O_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fd was just opened and nothing else owns it.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        };
    for d in dirs {
        dir = open_at(
            &dir,
            d,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )?;
    }
    let fd = open_at(
        &dir,
        file_name,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
    )?;
    let file = fs::File::from(fd);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "is not a regular file (a FIFO, socket or device); skipped",
        ));
    }
    if meta.len() > MAX_RECORD_BYTES {
        return Err(too_big());
    }
    Ok((file, meta))
}

/// The bytes of the regular file `path` below the data root `root`, opened
/// as [`open_record`] does, at most [`MAX_RECORD_BYTES`] (also when the file
/// grows while it is read). The one function for single-record reads.
pub fn read_record(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let (file, meta) = open_record(root, path)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(too_big());
    }
    Ok(bytes)
}

fn too_big() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "is larger than {} MiB, the most a record may hold; skipped",
            MAX_RECORD_BYTES / (1024 * 1024)
        ),
    )
}

fn outside() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "is not inside the data folder; not read",
    )
}

/// `path` relative to `root`: below root as given, below root resolved, or
/// already relative.
fn relative_to<'a>(root: &Path, path: &'a Path) -> io::Result<std::borrow::Cow<'a, Path>> {
    if path.is_relative() {
        return Ok(path.into());
    }
    if let Ok(rel) = path.strip_prefix(root) {
        return Ok(rel.into());
    }
    let real = fs::canonicalize(root)?;
    path.strip_prefix(&real)
        .map(|rel| rel.to_path_buf().into())
        .map_err(|_| outside())
}

/// Warning text for a JSON parse error: says when the nesting limit was hit.
pub(crate) fn json_error(e: &serde_json::Error) -> String {
    if e.to_string().contains("recursion limit") {
        format!("JSON nested deeper than {MAX_JSON_DEPTH} levels; skipped")
    } else {
        format!("invalid JSON (possibly written during a run): {e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        fs::create_dir_all(root.join("demo/files/real")).unwrap();
        fs::write(root.join("demo/files/real/a.json"), "inside").unwrap();
        fs::create_dir_all(tmp.path().join("outside")).unwrap();
        fs::write(tmp.path().join("outside/a.json"), "outside").unwrap();
        (tmp, root)
    }

    // A folder on the way that is (or was swapped for) a symlink is never
    // followed, also when it leads back inside the data root, so no swap
    // between a check and the open can lead outside (review F16; the
    // reviewer's directory swap made deterministic).
    #[test]
    fn a_symlink_in_the_middle_of_the_path_is_not_followed() {
        let (tmp, root) = fixture();
        symlink(tmp.path().join("outside"), root.join("demo/files/out")).unwrap();
        symlink(root.join("demo/files/real"), root.join("demo/files/alias")).unwrap();
        let reader = DataReader::new(&root);
        for via in ["out", "alias"] {
            let path = root.join("demo/files").join(via).join("a.json");
            let err = reader.read(&path).unwrap_err();
            assert!(err.contains("symbolic link"), "{via}: {err}");
            assert!(read_record(&root, &path).is_err(), "{via}");
        }
        assert_eq!(
            reader.read(&root.join("demo/files/real/a.json")).unwrap(),
            b"inside"
        );
    }

    // The project folder swapped for a symlink (the reviewer's
    // repro exchanges data/demo with a link to a folder outside) (review F16).
    #[test]
    fn a_project_folder_that_is_a_symlink_is_not_followed() {
        let (tmp, root) = fixture();
        symlink(tmp.path().join("outside"), root.join("swap")).unwrap();
        let err = DataReader::new(&root)
            .read(&root.join("swap/a.json"))
            .unwrap_err();
        assert!(err.contains("outside the data folder"), "{err}");
    }

    // A path that is not below the data root, or climbs out of
    // it with '..', is refused without being opened (review F16).
    #[test]
    fn paths_outside_the_root_are_refused() {
        let (tmp, root) = fixture();
        let reader = DataReader::new(&root);
        assert!(reader.read(&tmp.path().join("outside/a.json")).is_err());
        assert!(
            reader
                .read(&root.join("demo/../../outside/a.json"))
                .is_err()
        );
    }

    // A FIFO is skipped without blocking; the root itself may
    // be reached through a symlink (it is the user's choice; audit 3 kept).
    #[test]
    fn fifo_is_skipped_and_a_symlinked_root_is_fine() {
        let (tmp, root) = fixture();
        let fifo = root.join("demo/files/real/f.json");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo with a valid C string.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let err = DataReader::new(&root).read(&fifo).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let link = tmp.path().join("root-link");
        symlink(&root, &link).unwrap();
        assert_eq!(
            read_record(&link, &link.join("demo/files/real/a.json")).unwrap(),
            b"inside"
        );
    }
}
