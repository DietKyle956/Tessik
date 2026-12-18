//! Hub home resolution, directory preparation, process lock, and hub.json.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::HubError;

/// Owned directories created beneath the hub home with mode 0700.
pub const OWNED_DIRS: &[&[&str]] = &[
    &["sessions"],
    &["omp"],
    &["omp", "sessions"],
    &["artifacts"],
    &["logs"],
    &["keys"],
];

/// Exclusive process-lifetime lock on `<home>/hub.lock`.
#[derive(Debug)]
pub struct HomeLock {
    _file: File,
}

/// Resolve the hub home from `TESSIK_HOME` or platform defaults.
pub fn resolve_home() -> Result<PathBuf, HubError> {
    if let Some(raw) = std::env::var_os("TESSIK_HOME")
        && !raw.is_empty()
    {
        return Ok(PathBuf::from(raw));
    }
    default_home()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn default_home() -> Result<PathBuf, HubError> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("tessik"));
    }
    non_empty_env("HOME").map(|home| PathBuf::from(home).join(".local/share/tessik"))
}

#[cfg(target_os = "macos")]
fn default_home() -> Result<PathBuf, HubError> {
    non_empty_env("HOME").map(|home| PathBuf::from(home).join("Library/Application Support/tessik"))
}

#[cfg(windows)]
fn default_home() -> Result<PathBuf, HubError> {
    non_empty_env("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("tessik"))
}

#[cfg(not(any(windows, unix)))]
fn default_home() -> Result<PathBuf, HubError> {
    Err(HubError::InvalidConfig(
        "cannot resolve TESSIK_HOME on this platform".to_string(),
    ))
}

#[cfg(any(unix, windows))]
fn non_empty_env(name: &str) -> Result<std::ffi::OsString, HubError> {
    match std::env::var_os(name) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(HubError::InvalidConfig(format!(
            "cannot resolve TESSIK_HOME: {name} is not set"
        ))),
    }
}

/// Resolve the home, ensure it exists, and acquire the exclusive lock.
pub fn prepare_and_lock() -> Result<(PathBuf, HomeLock), HubError> {
    let home = resolve_home()?;
    ensure_home(&home)?;
    let lock = acquire_lock(&home)?;
    enforce_dir_mode(&home, 0o700)?;
    Ok((home, lock))
}

/// Ensure `home` exists as a real directory.
///
/// A freshly created home is created with mode 0700. An existing home is not
/// chmodded here; mode enforcement happens only after the lock is acquired.
/// Refuses symlinks and non-directory paths.
pub fn ensure_home(home: &Path) -> Result<(), HubError> {
    match fs::symlink_metadata(home) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(HubError::UnsafePath {
                    path: home.to_path_buf(),
                    reason: "a symlink",
                });
            }
            if !meta.is_dir() {
                return Err(HubError::UnsafePath {
                    path: home.to_path_buf(),
                    reason: "not a directory",
                });
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700).recursive(true);
                builder
                    .create(home)
                    .map_err(|err| HubError::io("creating TESSIK_HOME", err))?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(home)
                    .map_err(|err| HubError::io("creating TESSIK_HOME", err))?;
            }
            let meta = fs::symlink_metadata(home)
                .map_err(|err| HubError::io("inspecting TESSIK_HOME", err))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(HubError::UnsafePath {
                    path: home.to_path_buf(),
                    reason: "not a real directory",
                });
            }
            enforce_dir_mode(home, 0o700)
        }
        Err(err) => Err(HubError::io("inspecting TESSIK_HOME", err)),
    }
}

/// Acquire the exclusive hub lock without truncating or writing the file.
///
/// Only `hub.lock` is created/touched here. Mode enforcement on an existing
/// lock file happens only after the lock is actually acquired, so a refusal
/// (`AlreadyRunning`) mutates nothing.
pub fn acquire_lock(home: &Path) -> Result<HomeLock, HubError> {
    let path = home.join("hub.lock");
    let _ = file_exists_check(&path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(&path)
        .map_err(|err| HubError::io("opening hub.lock", err))?;
    match file.try_lock() {
        Ok(()) => {
            enforce_file_mode(&path, 0o600)?;
            Ok(HomeLock { _file: file })
        }
        Err(TryLockError::WouldBlock) => Err(HubError::AlreadyRunning),
        Err(TryLockError::Error(err)) => Err(HubError::io("locking hub.lock", err)),
    }
}

/// Prepare all owned directories beneath `home` with mode 0700.
pub fn prepare_owned_dirs(home: &Path) -> Result<(), HubError> {
    for components in OWNED_DIRS {
        let mut path = home.to_path_buf();
        for component in *components {
            path.push(component);
        }
        ensure_owned_dir(&path)?;
    }
    Ok(())
}

fn ensure_owned_dir(path: &Path) -> Result<(), HubError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(HubError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "a symlink",
                });
            }
            if !meta.is_dir() {
                return Err(HubError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "not a directory",
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(HubError::io("creating owned directory", err)),
                }
            }
            #[cfg(not(unix))]
            {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(HubError::io("creating owned directory", err)),
                }
            }
            let meta = fs::symlink_metadata(path)
                .map_err(|err| HubError::io("inspecting owned directory", err))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(HubError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "not a real directory",
                });
            }
        }
        Err(err) => return Err(HubError::io("inspecting owned directory", err)),
    }
    enforce_dir_mode(path, 0o700)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HubJson<'a> {
    base_url: &'a str,
    token: &'a str,
}

/// Atomically write `<home>/hub.json` with mode 0600.
pub fn write_hub_json(home: &Path, base_url: &str, token: &str) -> Result<(), HubError> {
    let hub_json = HubJson { base_url, token };
    let mut payload = serde_json::to_vec(&hub_json)
        .map_err(|_| HubError::InvalidConfig("failed to encode hub.json".to_string()))?;
    payload.push(b'\n');

    let target = home.join("hub.json");
    let _ = file_exists_check(&target)?;

    let temp = home.join(format!(
        ".hub.json.tmp-{}-{}",
        std::process::id(),
        random_suffix()?
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temp)
        .map_err(|err| HubError::io("creating hub.json temp file", err))?;

    let result = (|| -> Result<(), HubError> {
        enforce_file_mode(&temp, 0o600)?;
        file.write_all(&payload)
            .map_err(|err| HubError::io("writing hub.json", err))?;
        file.sync_all()
            .map_err(|err| HubError::io("syncing hub.json", err))?;
        drop(file);
        fs::rename(&temp, &target).map_err(|err| HubError::io("installing hub.json", err))?;
        enforce_file_mode(&target, 0o600)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Remove `<home>/hub.json`, ignoring NotFound.
///
/// Only a regular file is removed; symlinks and other non-regular paths are
/// left untouched and reported as unsafe.
pub fn remove_hub_json(home: &Path) -> Result<(), HubError> {
    let path = home.join("hub.json");
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(HubError::io("inspecting hub.json", err)),
    };
    if !meta.file_type().is_file() {
        return Err(HubError::UnsafePath {
            path,
            reason: "not a regular file",
        });
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(HubError::io("removing hub.json", err)),
    }
}

fn random_suffix() -> Result<String, HubError> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|err| HubError::TokenGeneration(format!("random source failed: {err}")))?;
    let mut out = String::with_capacity(16);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

/// Validate or create `<home>/hub.db` with mode 0600 before SQLite opens it.
///
/// Refuses symlinks and non-regular files. A missing database file is created
/// without truncation, and an existing file has its mode enforced to 0600.
pub fn prepare_hub_db(home: &Path) -> Result<PathBuf, HubError> {
    let path = home.join("hub.db");
    if file_exists_check(&path)? {
        enforce_file_mode(&path, 0o600)?;
        return Ok(path);
    }

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(file) => drop(file),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(HubError::io("creating hub.db", err)),
    }
    let _ = file_exists_check(&path)?;
    enforce_file_mode(&path, 0o600)?;
    Ok(path)
}

/// Enforce mode 0600 on `hub.db` and any present `hub.db-wal`/`hub.db-shm`.
///
/// Missing sidecar files are ignored; symlinks and non-regular paths are
/// refused.
pub fn enforce_hub_db_modes(home: &Path) -> Result<(), HubError> {
    for name in ["hub.db", "hub.db-wal", "hub.db-shm"] {
        let path = home.join(name);
        if file_exists_check(&path)? {
            enforce_file_mode(&path, 0o600)?;
        }
    }
    Ok(())
}

/// Return whether `path` exists as a regular file, refusing symlinks and
/// non-file paths.
pub(crate) fn file_exists_check(path: &Path) -> Result<bool, HubError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(HubError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "a symlink",
                });
            }
            if !meta.is_file() {
                return Err(HubError::UnsafePath {
                    path: path.to_path_buf(),
                    reason: "not a regular file",
                });
            }
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(HubError::io("inspecting managed file", err)),
    }
}

/// Enforce mode 0600 on a managed file.
pub(crate) fn enforce_file_mode(path: &Path, mode: u32) -> Result<(), HubError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, permissions)
            .map_err(|err| HubError::io("setting file permissions", err))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Enforce mode 0700 on a managed directory.
pub(crate) fn enforce_dir_mode(path: &Path, mode: u32) -> Result<(), HubError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, permissions)
            .map_err(|err| HubError::io("setting directory permissions", err))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode_of(path: &Path) -> u32 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(path).unwrap().permissions().mode() & 0o777
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            0
        }
    }

    #[test]
    fn owned_dirs_and_hub_json_modes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        ensure_home(&home).unwrap();
        prepare_owned_dirs(&home).unwrap();
        write_hub_json(&home, "http://127.0.0.1:1234", "tok").unwrap();

        #[cfg(unix)]
        {
            assert_eq!(mode_of(&home), 0o700);
            for components in OWNED_DIRS {
                let mut path = home.clone();
                for c in *components {
                    path.push(c);
                }
                assert_eq!(mode_of(&path), 0o700, "{}", path.display());
            }
            assert_eq!(mode_of(&home.join("hub.json")), 0o600);
        }
        let text = fs::read_to_string(home.join("hub.json")).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["baseUrl"], "http://127.0.0.1:1234");
        assert_eq!(value["token"], "tok");
        assert_eq!(value.as_object().unwrap().len(), 2);

        remove_hub_json(&home).unwrap();
        assert!(!home.join("hub.json").exists());
        remove_hub_json(&home).unwrap();
    }
}
