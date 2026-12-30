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
    &["repos"],
    &["workspaces"],
];

/// Top-level Hub-owned roots whose contents are managed by git operations.
///
/// The root directory itself is validated as a real owner-only `0700`
/// directory, but its contents are exempt from recursive mode enforcement and
/// symlink scanning: git worktrees, clone contents, and executable or
/// world-accessible files inside them must remain untouched.
#[cfg(unix)]
const GIT_MANAGED_ROOTS: &[&str] = &["repos", "workspaces"];

/// Files managed directly beneath the hub home with mode 0600.
pub const MANAGED_HOME_FILES: &[&str] = &[
    "config.toml",
    "hub.json",
    "hub.lock",
    "hub.db",
    "hub.db-wal",
    "hub.db-shm",
];

const HUB_DB_FILES: &[&str] = &["hub.db", "hub.db-wal", "hub.db-shm"];

/// Restrict the process umask to 0077 so newly created state is owner-only
/// from creation. Safe no-op on platforms without POSIX umask semantics.
pub fn restrict_process_umask() {
    #[cfg(unix)]
    {
        use nix::sys::stat::{Mode, umask};
        let _ = umask(Mode::from_bits_truncate(0o077));
    }
}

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
    Ok((home, lock))
}

/// Validate the Hub-owned home tree, prepare missing owned directories, and
/// recursively enforce owner-only modes on every directory and file.
///
/// On Unix every managed path must be owned by the current effective uid and
/// must be a real directory or regular file; symlinks and non-regular entries
/// anywhere in the tree are refused before any mode is changed. Existing
/// files are repaired with chmod without altering their contents, and the
/// resulting mode is verified. On non-Unix owner-only ACL enforcement is
/// unavailable and startup fails closed with a typed error.
pub fn enforce_home_permissions(home: &Path) -> Result<(), HubError> {
    #[cfg(unix)]
    {
        enforce_home_permissions_unix(home)
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        Err(HubError::OwnerOnlyUnsupported)
    }
}

#[cfg(unix)]
fn enforce_home_permissions_unix(home: &Path) -> Result<(), HubError> {
    let mut targets: Vec<(PathBuf, bool)> = Vec::new();

    let home_meta =
        fs::symlink_metadata(home).map_err(|err| HubError::io("inspecting TESSIK_HOME", err))?;
    if home_meta.file_type().is_symlink() {
        return Err(HubError::UnsafePath {
            path: home.to_path_buf(),
            reason: "a symlink",
        });
    }
    if !home_meta.is_dir() {
        return Err(HubError::UnsafePath {
            path: home.to_path_buf(),
            reason: "not a directory",
        });
    }
    ensure_current_owner(home, &home_meta)?;
    targets.push((home.to_path_buf(), true));

    for components in OWNED_DIRS {
        let mut path = home.to_path_buf();
        for component in *components {
            path.push(component);
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HubError::UnsafePath {
                        path,
                        reason: "a symlink",
                    });
                }
                if !meta.is_dir() {
                    return Err(HubError::UnsafePath {
                        path,
                        reason: "not a directory",
                    });
                }
                ensure_current_owner(&path, &meta)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(HubError::io("inspecting owned directory", err)),
        }
    }

    for name in MANAGED_HOME_FILES {
        let path = home.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HubError::UnsafePath {
                        path,
                        reason: "a symlink",
                    });
                }
                if !meta.is_file() {
                    return Err(HubError::UnsafePath {
                        path,
                        reason: "not a regular file",
                    });
                }
                ensure_current_owner(&path, &meta)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(HubError::io("inspecting managed file", err)),
        }
    }

    collect_managed_tree(home, home, &mut targets)?;

    // Validation succeeded; create missing owned dirs and repair all modes.
    prepare_owned_dirs(home)?;
    for (path, is_dir) in &targets {
        if *is_dir {
            enforce_dir_mode(path, 0o700)?;
        } else {
            enforce_file_mode(path, 0o600)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn collect_managed_tree(
    home: &Path,
    dir: &Path,
    targets: &mut Vec<(PathBuf, bool)>,
) -> Result<(), HubError> {
    let entries =
        fs::read_dir(dir).map_err(|err| HubError::io("reading managed directory", err))?;
    for entry in entries {
        let entry = entry.map_err(|err| HubError::io("reading managed directory entry", err))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| HubError::io("inspecting managed path", err))?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            return Err(HubError::UnsafePath {
                path,
                reason: "a symlink",
            });
        }
        let is_git_managed_root = dir == home
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| GIT_MANAGED_ROOTS.contains(&name));
        if is_git_managed_root {
            if !file_type.is_dir() {
                return Err(HubError::UnsafePath {
                    path,
                    reason: "not a directory",
                });
            }
            ensure_current_owner(&path, &meta)?;
            targets.push((path, true));
            continue;
        }
        if file_type.is_dir() {
            ensure_current_owner(&path, &meta)?;
            targets.push((path.clone(), true));
            collect_managed_tree(home, &path, targets)?;
        } else if file_type.is_file() {
            ensure_current_owner(&path, &meta)?;
            targets.push((path, false));
        } else {
            return Err(HubError::UnsafePath {
                path,
                reason: "neither a regular file nor a directory",
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn ensure_current_owner(path: &Path, meta: &fs::Metadata) -> Result<(), HubError> {
    use std::os::unix::fs::MetadataExt;
    let current = nix::unistd::geteuid().as_raw();
    if meta.uid() != current {
        return Err(HubError::UnsafePath {
            path: path.to_path_buf(),
            reason: "not owned by the current user",
        });
    }
    Ok(())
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
            #[cfg(unix)]
            ensure_current_owner(home, &meta)?;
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
/// Only `hub.lock` is created/opened here. Mode and ownership enforcement on
/// an existing lock file happens during home hardening after the lock is
/// acquired, so a refusal (`AlreadyRunning`) mutates nothing.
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
        Ok(()) => Ok(HomeLock { _file: file }),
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

pub(crate) fn ensure_owned_dir(path: &Path) -> Result<(), HubError> {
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
    if !file_exists_check(&path)? {
        return Ok(());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(HubError::io("removing hub.json", err)),
    }
}

pub(crate) fn random_suffix() -> Result<String, HubError> {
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
/// Refuses symlinks, non-regular files, and wrong-owner paths. Pre-existing
/// `hub.db-wal`/`hub.db-shm` sidecars are validated and enforced to 0600
/// before SQLite can open or follow them. A missing database file is created
/// without truncation, and an existing file has its mode enforced to 0600.
pub fn prepare_hub_db(home: &Path) -> Result<PathBuf, HubError> {
    let existing = existing_hub_db_files(home)?;
    for path in &existing {
        enforce_file_mode(path, 0o600)?;
    }

    let path = home.join("hub.db");
    if existing.iter().any(|existing_path| existing_path == &path) {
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
/// Missing sidecar files are ignored; symlinks, non-regular paths, and paths
/// not owned by the current user are refused before any mode is changed.
pub fn enforce_hub_db_modes(home: &Path) -> Result<(), HubError> {
    let existing = existing_hub_db_files(home)?;
    for path in &existing {
        enforce_file_mode(path, 0o600)?;
    }
    Ok(())
}

fn existing_hub_db_files(home: &Path) -> Result<Vec<PathBuf>, HubError> {
    let mut existing = Vec::new();
    for name in HUB_DB_FILES {
        let path = home.join(name);
        if file_exists_check(&path)? {
            existing.push(path);
        }
    }
    Ok(existing)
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
            #[cfg(unix)]
            ensure_current_owner(path, &meta)?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(HubError::io("inspecting managed file", err)),
    }
}

/// Enforce an exact owner-only mode on a managed file and verify the result.
pub(crate) fn enforce_file_mode(path: &Path, mode: u32) -> Result<(), HubError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)
            .map_err(|err| HubError::io("inspecting managed file", err))?;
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
        ensure_current_owner(path, &meta)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| HubError::io("setting file permissions", err))?;
        let meta = fs::symlink_metadata(path)
            .map_err(|err| HubError::io("verifying file permissions", err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(HubError::UnsafePath {
                path: path.to_path_buf(),
                reason: "not a regular file",
            });
        }
        ensure_current_owner(path, &meta)?;
        if meta.permissions().mode() & 0o7777 != mode & 0o7777 {
            return Err(HubError::io(
                "verifying file permissions",
                std::io::Error::other("resulting mode does not match owner-only mode"),
            ));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Enforce an exact owner-only mode on a managed directory and verify it.
pub(crate) fn enforce_dir_mode(path: &Path, mode: u32) -> Result<(), HubError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)
            .map_err(|err| HubError::io("inspecting managed directory", err))?;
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
        ensure_current_owner(path, &meta)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| HubError::io("setting directory permissions", err))?;
        let meta = fs::symlink_metadata(path)
            .map_err(|err| HubError::io("verifying directory permissions", err))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(HubError::UnsafePath {
                path: path.to_path_buf(),
                reason: "not a directory",
            });
        }
        ensure_current_owner(path, &meta)?;
        if meta.permissions().mode() & 0o7777 != mode & 0o7777 {
            return Err(HubError::io(
                "verifying directory permissions",
                std::io::Error::other("resulting mode does not match owner-only mode"),
            ));
        }
        Ok(())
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

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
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

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_repairs_recursive_modes_without_altering_content() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        ensure_home(&home).unwrap();
        set_mode(&home, 0o755);

        let nested_dirs = [
            "sessions/s1",
            "omp/sessions/s1/home",
            "artifacts/ab",
            "logs/rotated",
            "keys",
        ];
        for rel in nested_dirs {
            let path = home.join(rel);
            fs::create_dir_all(&path).unwrap();
            set_mode(&path, 0o755);
        }
        for components in OWNED_DIRS {
            let mut path = home.clone();
            for component in *components {
                path.push(component);
            }
            if !path.exists() {
                fs::create_dir_all(&path).unwrap();
            }
            set_mode(&path, 0o755);
        }

        let files = [
            ("config.toml", "hub_name = \"Tessik\"\n"),
            ("hub.json", "{\"baseUrl\":\"x\"}\n"),
            ("hub.lock", "lock"),
            ("hub.db", "db"),
            ("hub.db-wal", "wal"),
            ("hub.db-shm", "shm"),
            ("sessions/s1/prompt.txt", "prompt"),
            ("omp/sessions/s1/home/state.json", "state"),
            ("omp/sessions/s1/transcript.jsonl", "transcript"),
            ("artifacts/ab/blob", "blob"),
            ("logs/rotated/app.log", "log"),
            ("keys/key.bin", "key"),
        ];
        for (rel, contents) in files {
            let path = home.join(rel);
            fs::write(&path, contents).unwrap();
            set_mode(&path, 0o644);
        }

        enforce_home_permissions(&home).unwrap();

        assert_eq!(mode_of(&home), 0o700);
        for rel in nested_dirs {
            assert_eq!(mode_of(&home.join(rel)), 0o700, "{rel}");
        }
        for components in OWNED_DIRS {
            let mut path = home.clone();
            for component in *components {
                path.push(component);
            }
            assert_eq!(mode_of(&path), 0o700, "{}", path.display());
        }
        for (rel, contents) in files {
            let path = home.join(rel);
            assert_eq!(mode_of(&path), 0o600, "{rel}");
            assert_eq!(fs::read_to_string(&path).unwrap(), contents, "{rel}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_refuses_nested_symlink_before_mutating() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        ensure_home(&home).unwrap();
        set_mode(&home, 0o755);

        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("sentinel"), "keep").unwrap();

        let rotated = home.join("logs/rotated");
        fs::create_dir_all(&rotated).unwrap();
        set_mode(&rotated, 0o755);
        symlink(outside.join("sentinel"), rotated.join("leak")).unwrap();

        let config = home.join("config.toml");
        fs::write(&config, "hub_name = \"Tessik\"\n").unwrap();
        set_mode(&config, 0o644);

        let err = enforce_home_permissions(&home).unwrap_err();
        assert!(matches!(err, HubError::UnsafePath { .. }), "{err:?}");
        assert_eq!(
            fs::read_to_string(outside.join("sentinel")).unwrap(),
            "keep"
        );
        assert!(
            fs::symlink_metadata(rotated.join("leak"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(mode_of(&home), 0o755);
        assert_eq!(mode_of(&rotated), 0o755);
        assert_eq!(mode_of(&config), 0o644);
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "hub_name = \"Tessik\"\n"
        );
        for components in [
            &["sessions"][..],
            &["omp"][..],
            &["artifacts"][..],
            &["keys"][..],
            &["repos"][..],
            &["workspaces"][..],
        ] {
            let mut path = home.clone();
            for component in components {
                path.push(component);
            }
            assert!(!path.exists(), "refusal must not create {}", path.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_refuses_non_regular_entry_before_mutating() {
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        ensure_home(&home).unwrap();
        set_mode(&home, 0o755);
        let artifacts = home.join("artifacts");
        fs::create_dir_all(&artifacts).unwrap();
        set_mode(&artifacts, 0o755);
        let _listener = UnixListener::bind(artifacts.join("sock")).unwrap();

        let err = enforce_home_permissions(&home).unwrap_err();
        assert!(
            matches!(err, HubError::UnsafePath { reason, .. } if reason == "neither a regular file nor a directory"),
            "{err:?}"
        );
        assert_eq!(mode_of(&home), 0o755);
        assert_eq!(mode_of(&artifacts), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn prepare_hub_db_rejects_symlink_sidecar_without_touching_target() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let outside = dir.path().join("outside-wal");
        fs::write(&outside, b"keep-wal").unwrap();
        symlink(&outside, home.join("hub.db-wal")).unwrap();

        let err = prepare_hub_db(&home).unwrap_err();
        assert!(matches!(err, HubError::UnsafePath { .. }), "{err:?}");
        assert_eq!(fs::read(&outside).unwrap(), b"keep-wal");
        assert!(
            fs::symlink_metadata(home.join("hub.db-wal"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!home.join("hub.db").exists());
    }

    #[cfg(unix)]
    #[test]
    fn prepare_hub_db_rejects_non_regular_sidecar_without_mutating() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let shm = home.join("hub.db-shm");
        fs::create_dir(&shm).unwrap();

        let err = prepare_hub_db(&home).unwrap_err();
        assert!(matches!(err, HubError::UnsafePath { .. }), "{err:?}");
        assert!(shm.is_dir());
        assert!(!home.join("hub.db").exists());
    }

    #[cfg(unix)]
    #[test]
    fn prepare_hub_db_repairs_existing_db_and_sidecar_modes_without_content_change() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        for (name, contents) in [
            ("hub.db", "db-bytes"),
            ("hub.db-wal", "wal-bytes"),
            ("hub.db-shm", "shm-bytes"),
        ] {
            let path = home.join(name);
            fs::write(&path, contents).unwrap();
            set_mode(&path, 0o644);
        }

        let db = prepare_hub_db(&home).unwrap();
        assert_eq!(db, home.join("hub.db"));
        for (name, contents) in [
            ("hub.db", "db-bytes"),
            ("hub.db-wal", "wal-bytes"),
            ("hub.db-shm", "shm-bytes"),
        ] {
            let path = home.join(name);
            assert_eq!(mode_of(&path), 0o600, "{name}");
            assert_eq!(fs::read_to_string(&path).unwrap(), contents, "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_repairs_git_managed_roots_without_touching_contents() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        ensure_home(&home).unwrap();
        set_mode(&home, 0o755);

        for root in ["repos", "workspaces"] {
            let path = home.join(root);
            fs::create_dir_all(&path).unwrap();
            set_mode(&path, 0o755);
        }

        let repo_dir = home.join("repos/r1");
        let nested = repo_dir.join("nested");
        fs::create_dir_all(&nested).unwrap();
        set_mode(&repo_dir, 0o755);
        set_mode(&nested, 0o777);

        let executable = repo_dir.join("run.sh");
        fs::write(&executable, "#!/bin/sh\necho hi\n").unwrap();
        set_mode(&executable, 0o755);
        let world = repo_dir.join("world.txt");
        fs::write(&world, "world").unwrap();
        set_mode(&world, 0o666);

        let outside = dir.path().join("outside");
        fs::write(&outside, "keep").unwrap();
        set_mode(&outside, 0o644);
        let link = repo_dir.join("link");
        symlink(&outside, &link).unwrap();

        let workspace_file = home.join("workspaces/ws.txt");
        fs::write(&workspace_file, "ws").unwrap();
        set_mode(&workspace_file, 0o664);

        let config = home.join("config.toml");
        fs::write(&config, "hub_name = \"Tessik\"\n").unwrap();
        set_mode(&config, 0o644);

        enforce_home_permissions(&home).unwrap();

        assert_eq!(mode_of(&home), 0o700);
        assert_eq!(mode_of(&home.join("repos")), 0o700);
        assert_eq!(mode_of(&home.join("workspaces")), 0o700);
        assert_eq!(mode_of(&repo_dir), 0o755);
        assert_eq!(mode_of(&nested), 0o777);
        assert_eq!(mode_of(&executable), 0o755);
        assert_eq!(mode_of(&world), 0o666);
        assert_eq!(mode_of(&workspace_file), 0o664);
        assert_eq!(mode_of(&config), 0o600);
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            "hub_name = \"Tessik\"\n"
        );
        assert_eq!(
            fs::read_to_string(&executable).unwrap(),
            "#!/bin/sh\necho hi\n"
        );
        assert_eq!(fs::read_to_string(&world).unwrap(), "world");
        assert_eq!(fs::read_to_string(&workspace_file).unwrap(), "ws");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep");
        assert_eq!(mode_of(&outside), 0o644);
    }

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_refuses_git_managed_root_symlink_before_mutating() {
        use std::os::unix::fs::symlink;

        for root in ["repos", "workspaces"] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            ensure_home(&home).unwrap();
            set_mode(&home, 0o755);

            let outside = dir.path().join("outside");
            fs::create_dir_all(&outside).unwrap();
            set_mode(&outside, 0o755);
            fs::write(outside.join("sentinel"), "keep").unwrap();
            set_mode(&outside.join("sentinel"), 0o644);

            symlink(&outside, home.join(root)).unwrap();
            let config = home.join("config.toml");
            fs::write(&config, "hub_name = \"Tessik\"\n").unwrap();
            set_mode(&config, 0o644);

            let err = enforce_home_permissions(&home).unwrap_err();
            assert!(matches!(err, HubError::UnsafePath { .. }), "{err:?}");
            assert_eq!(mode_of(&home), 0o755);
            assert_eq!(mode_of(&config), 0o644);
            assert_eq!(mode_of(&outside), 0o755);
            assert_eq!(mode_of(&outside.join("sentinel")), 0o644);
            assert_eq!(
                fs::read_to_string(outside.join("sentinel")).unwrap(),
                "keep"
            );
            assert!(
                fs::symlink_metadata(home.join(root))
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            for missing in ["sessions", "omp", "artifacts", "logs", "keys"] {
                assert!(
                    !home.join(missing).exists(),
                    "refusal must not create {}",
                    home.join(missing).display()
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn enforce_home_permissions_refuses_git_managed_root_regular_file_before_mutating() {
        for root in ["repos", "workspaces"] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            ensure_home(&home).unwrap();
            set_mode(&home, 0o755);

            let file = home.join(root);
            fs::write(&file, "not a directory").unwrap();
            set_mode(&file, 0o644);

            let err = enforce_home_permissions(&home).unwrap_err();
            assert!(matches!(err, HubError::UnsafePath { .. }), "{err:?}");
            assert_eq!(mode_of(&home), 0o755);
            assert_eq!(mode_of(&file), 0o644);
            assert_eq!(fs::read_to_string(&file).unwrap(), "not a directory");
            for missing in ["sessions", "omp", "artifacts", "logs", "keys"] {
                assert!(!home.join(missing).exists());
            }
        }
    }

    #[cfg(not(unix))]
    #[test]
    fn enforce_home_permissions_refuses_platform_without_owner_only_enforcement() {
        let dir = tempfile::tempdir().unwrap();
        let err = enforce_home_permissions(dir.path()).unwrap_err();
        assert!(matches!(err, HubError::OwnerOnlyUnsupported));
        assert_eq!(err.code(), "owner_only_unsupported");
    }
}
