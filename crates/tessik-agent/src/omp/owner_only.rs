//! Owner-only filesystem primitives for the OMP probe cache and temporary
//! probe home (ADR 0004, ADR 0011).
//!
//! Every directory is `0700`, every file is `0600`, symlinks and wrong-owner
//! entries are refused without following them, and cache writes install via a
//! same-directory `create_new` temporary file, fsync, and atomic rename. On
//! platforms without owner-only enforcement every operation fails closed.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::{SystemTime, UNIX_EPOCH};

/// Typed owner-only filesystem failure.
///
/// Some variants are constructed only on Unix or only on non-Unix builds.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OwnerOnlyError {
    InvalidPath {
        reason: &'static str,
    },
    OwnerOnlyUnsupported,
    UnsafePath {
        path: PathBuf,
        reason: &'static str,
    },
    InsecureMode {
        path: PathBuf,
        mode: u32,
    },
    Io {
        operation: &'static str,
        path: PathBuf,
        kind: io::ErrorKind,
    },
}

impl fmt::Display for OwnerOnlyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { reason } => write!(formatter, "invalid path: {reason}"),
            Self::OwnerOnlyUnsupported => {
                formatter.write_str("owner-only file permissions are unsupported on this platform")
            }
            Self::UnsafePath { path, reason } => {
                write!(formatter, "unsafe path {}: {reason}", path.display())
            }
            Self::InsecureMode { path, mode } => {
                write!(
                    formatter,
                    "path {} has insecure mode {mode:04o}",
                    path.display()
                )
            }
            Self::Io {
                operation,
                path,
                kind,
            } => write!(
                formatter,
                "failed to {operation} {}: {kind:?}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for OwnerOnlyError {}

/// Validate that a managed base path is absolute and contains no NUL byte.
pub(crate) fn validate_absolute_path(path: &Path) -> Result<(), OwnerOnlyError> {
    if !path.is_absolute() {
        return Err(OwnerOnlyError::InvalidPath {
            reason: "must be absolute",
        });
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(OwnerOnlyError::InvalidPath {
            reason: "contains a NUL byte",
        });
    }
    Ok(())
}

#[cfg(unix)]
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
fn unique_suffix() -> String {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), counter, nanos)
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    use super::{OwnerOnlyError, unique_suffix};

    fn io_error(operation: &'static str, path: &Path, error: io::Error) -> OwnerOnlyError {
        OwnerOnlyError::Io {
            operation,
            path: path.to_path_buf(),
            kind: error.kind(),
        }
    }

    fn check_owner(path: &Path, meta: &fs::Metadata) -> Result<(), OwnerOnlyError> {
        let current = nix::unistd::geteuid().as_raw();
        if meta.uid() != current {
            return Err(OwnerOnlyError::UnsafePath {
                path: path.to_path_buf(),
                reason: "not owned by the current user",
            });
        }
        Ok(())
    }

    fn check_dir_type_owner(path: &Path, meta: &fs::Metadata) -> Result<(), OwnerOnlyError> {
        if meta.file_type().is_symlink() {
            return Err(OwnerOnlyError::UnsafePath {
                path: path.to_path_buf(),
                reason: "a symlink",
            });
        }
        if !meta.is_dir() {
            return Err(OwnerOnlyError::UnsafePath {
                path: path.to_path_buf(),
                reason: "not a directory",
            });
        }
        check_owner(path, meta)
    }

    fn check_mode(path: &Path, meta: &fs::Metadata, expected: u32) -> Result<(), OwnerOnlyError> {
        let mode = meta.permissions().mode() & 0o777;
        if mode != expected {
            return Err(OwnerOnlyError::InsecureMode {
                path: path.to_path_buf(),
                mode,
            });
        }
        Ok(())
    }

    fn validate_dir(path: &Path, meta: &fs::Metadata) -> Result<(), OwnerOnlyError> {
        check_dir_type_owner(path, meta)?;
        check_mode(path, meta, 0o700)
    }

    pub(super) fn ensure_owned_dir(path: &Path, create: bool) -> Result<bool, OwnerOnlyError> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                validate_dir(path, &meta)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(false);
                }
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let meta = fs::symlink_metadata(path)
                            .map_err(|error| io_error("inspect directory", path, error))?;
                        validate_dir(path, &meta)?;
                        return Ok(true);
                    }
                    Err(error) => return Err(io_error("create directory", path, error)),
                }
                let meta = fs::symlink_metadata(path)
                    .map_err(|error| io_error("inspect directory", path, error))?;
                check_dir_type_owner(path, &meta)?;
                fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                    .map_err(|error| io_error("set directory mode", path, error))?;
                let meta = fs::symlink_metadata(path)
                    .map_err(|error| io_error("verify directory mode", path, error))?;
                validate_dir(path, &meta)?;
                Ok(true)
            }
            Err(error) => Err(io_error("inspect directory", path, error)),
        }
    }

    fn check_file_type_owner(path: &Path, meta: &fs::Metadata) -> Result<(), OwnerOnlyError> {
        if meta.file_type().is_symlink() {
            return Err(OwnerOnlyError::UnsafePath {
                path: path.to_path_buf(),
                reason: "a symlink",
            });
        }
        if !meta.is_file() {
            return Err(OwnerOnlyError::UnsafePath {
                path: path.to_path_buf(),
                reason: "not a regular file",
            });
        }
        check_owner(path, meta)
    }

    fn validate_file(path: &Path, meta: &fs::Metadata) -> Result<(), OwnerOnlyError> {
        check_file_type_owner(path, meta)?;
        check_mode(path, meta, 0o600)
    }

    pub(super) fn write_file_owner_only(
        path: &Path,
        contents: &[u8],
    ) -> Result<(), OwnerOnlyError> {
        match fs::symlink_metadata(path) {
            Ok(meta) => validate_file(path, &meta)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("inspect file", path, error)),
        }

        let mut options = OpenOptions::new();
        options
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW);
        let mut file = options
            .open(path)
            .map_err(|error| io_error("open file", path, error))?;
        let meta = file
            .metadata()
            .map_err(|error| io_error("inspect file", path, error))?;
        check_file_type_owner(path, &meta)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|error| io_error("set file mode", path, error))?;
        let meta = file
            .metadata()
            .map_err(|error| io_error("verify file mode", path, error))?;
        validate_file(path, &meta)?;
        file.write_all(contents)
            .map_err(|error| io_error("write file", path, error))?;
        file.flush()
            .map_err(|error| io_error("flush file", path, error))
    }

    pub(super) fn read_owner_only_file(path: &Path) -> Result<Option<Vec<u8>>, OwnerOnlyError> {
        match fs::symlink_metadata(path) {
            Ok(meta) => validate_file(path, &meta)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("inspect file", path, error)),
        }

        let mut options = OpenOptions::new();
        options.read(true).custom_flags(nix::libc::O_NOFOLLOW);
        let mut file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("open file", path, error)),
        };
        let meta = file
            .metadata()
            .map_err(|error| io_error("inspect file", path, error))?;
        validate_file(path, &meta)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|error| io_error("read file", path, error))?;
        Ok(Some(bytes))
    }

    fn open_temp_file(parent: &Path, file_name: &str) -> Result<(PathBuf, File), OwnerOnlyError> {
        for _ in 0..8 {
            let temp = parent.join(format!(".{file_name}.tmp-{}", unique_suffix()));
            let mut options = OpenOptions::new();
            options
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(nix::libc::O_NOFOLLOW);
            match options.open(&temp) {
                Ok(file) => return Ok((temp, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error("create temporary file", &temp, error)),
            }
        }
        Err(OwnerOnlyError::Io {
            operation: "create temporary file",
            path: parent.to_path_buf(),
            kind: io::ErrorKind::AlreadyExists,
        })
    }

    pub(super) fn atomic_write_owner_only(
        target: &Path,
        contents: &[u8],
    ) -> Result<(), OwnerOnlyError> {
        let parent = target.parent().ok_or(OwnerOnlyError::InvalidPath {
            reason: "missing parent directory",
        })?;
        match fs::symlink_metadata(target) {
            Ok(meta) => validate_file(target, &meta)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("inspect file", target, error)),
        }
        let file_name = target
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|name| !name.is_empty())
            .ok_or(OwnerOnlyError::InvalidPath {
                reason: "invalid file name",
            })?;

        let (temp, mut file) = open_temp_file(parent, file_name)?;
        let write_result = (|| -> Result<(), OwnerOnlyError> {
            let meta = file
                .metadata()
                .map_err(|error| io_error("inspect temporary file", &temp, error))?;
            check_file_type_owner(&temp, &meta)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|error| io_error("set temporary file mode", &temp, error))?;
            let meta = file
                .metadata()
                .map_err(|error| io_error("verify temporary file mode", &temp, error))?;
            validate_file(&temp, &meta)?;
            file.write_all(contents)
                .map_err(|error| io_error("write temporary file", &temp, error))?;
            file.sync_all()
                .map_err(|error| io_error("sync temporary file", &temp, error))
        })();
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temp, target) {
            let _ = fs::remove_file(&temp);
            return Err(io_error("install file", target, error));
        }
        let meta = fs::symlink_metadata(target)
            .map_err(|error| io_error("verify installed file", target, error))?;
        validate_file(target, &meta)
    }

    pub(super) fn create_unique_dir(
        parent: &Path,
        prefix: &str,
    ) -> Result<PathBuf, OwnerOnlyError> {
        for _ in 0..8 {
            let path = parent.join(format!("{prefix}{}", unique_suffix()));
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                        .map_err(|error| io_error("set directory mode", &path, error))?;
                    let meta = fs::symlink_metadata(&path)
                        .map_err(|error| io_error("inspect directory", &path, error))?;
                    validate_dir(&path, &meta)?;
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_error("create directory", &path, error)),
            }
        }
        Err(OwnerOnlyError::Io {
            operation: "create unique directory",
            path: parent.to_path_buf(),
            kind: io::ErrorKind::AlreadyExists,
        })
    }

    pub(super) fn remove_dir_tree(path: &Path) -> Result<(), OwnerOnlyError> {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error("inspect directory", path, error)),
            Ok(meta) if meta.file_type().is_symlink() => {
                fs::remove_file(path).map_err(|error| io_error("remove path", path, error))
            }
            Ok(meta) if meta.is_dir() => {
                fs::remove_dir_all(path).map_err(|error| io_error("remove directory", path, error))
            }
            Ok(_) => fs::remove_file(path).map_err(|error| io_error("remove file", path, error)),
        }
    }
}

#[cfg(unix)]
pub(crate) fn ensure_owned_dir(path: &Path, create: bool) -> Result<bool, OwnerOnlyError> {
    unix::ensure_owned_dir(path, create)
}

#[cfg(unix)]
pub(crate) fn write_file_owner_only(path: &Path, contents: &[u8]) -> Result<(), OwnerOnlyError> {
    unix::write_file_owner_only(path, contents)
}

#[cfg(unix)]
pub(crate) fn read_owner_only_file(path: &Path) -> Result<Option<Vec<u8>>, OwnerOnlyError> {
    unix::read_owner_only_file(path)
}

#[cfg(unix)]
pub(crate) fn atomic_write_owner_only(
    target: &Path,
    contents: &[u8],
) -> Result<(), OwnerOnlyError> {
    unix::atomic_write_owner_only(target, contents)
}

#[cfg(unix)]
pub(crate) fn create_unique_dir(parent: &Path, prefix: &str) -> Result<PathBuf, OwnerOnlyError> {
    unix::create_unique_dir(parent, prefix)
}

#[cfg(unix)]
pub(crate) fn remove_dir_tree(path: &Path) -> Result<(), OwnerOnlyError> {
    unix::remove_dir_tree(path)
}

#[cfg(not(unix))]
pub(crate) fn ensure_owned_dir(_path: &Path, _create: bool) -> Result<bool, OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}

#[cfg(not(unix))]
pub(crate) fn write_file_owner_only(_path: &Path, _contents: &[u8]) -> Result<(), OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}

#[cfg(not(unix))]
pub(crate) fn read_owner_only_file(_path: &Path) -> Result<Option<Vec<u8>>, OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}

#[cfg(not(unix))]
pub(crate) fn atomic_write_owner_only(
    _target: &Path,
    _contents: &[u8],
) -> Result<(), OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}

#[cfg(not(unix))]
pub(crate) fn create_unique_dir(_parent: &Path, _prefix: &str) -> Result<PathBuf, OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}

#[cfg(not(unix))]
pub(crate) fn remove_dir_tree(_path: &Path) -> Result<(), OwnerOnlyError> {
    Err(OwnerOnlyError::OwnerOnlyUnsupported)
}
