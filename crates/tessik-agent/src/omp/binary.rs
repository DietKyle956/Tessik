//! Pinned OMP binary resolution, pre-spawn verification, and version probe.
//!
//! Resolution is hermetic and fail-closed: it considers only an explicit
//! override, the managed `<TESSIK_HOME>/omp/<version>/omp` copy, and the
//! bundled resource beside the Hub executable. It never consults `PATH`,
//! ambient OMP installations, npm, or OMP's self-update (ADR 0004, ADR 0011).

use std::fmt;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::omp::manifest::{OmpCapabilities, OmpManifest, SUPPORTED_TARGETS};
use crate::omp::sha256_file;

/// Explicit, hermetic inputs to binary resolution.
#[derive(Debug, Clone, Copy)]
pub struct ResolutionInputs<'a> {
    /// Validated pinned manifest.
    pub manifest: &'a OmpManifest,
    /// Explicit override path, typically `TESSIK_OMP_BIN`.
    pub override_path: Option<&'a Path>,
    /// Tessik state home, typically `TESSIK_HOME`.
    pub tessik_home: &'a Path,
    /// Path of the Hub executable used to locate bundled resources.
    pub hub_exe: &'a Path,
    /// Target triple selecting the pinned manifest entry.
    pub target: &'a str,
}

/// A resolved, hash-verified OMP binary ready for spawning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedOmpBinary {
    /// Absolute path to the verified executable.
    pub path: PathBuf,
    /// Pinned manifest version.
    pub version: String,
    /// Probed capability flags from the pinned manifest.
    pub capabilities: OmpCapabilities,
}

/// A verified OMP binary that passed the `--version` startup probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmpLaunch {
    binary: VerifiedOmpBinary,
}

impl OmpLaunch {
    /// Resolve, verify, and probe the pinned OMP binary before first spawn.
    pub fn prepare(inputs: &ResolutionInputs<'_>) -> Result<Self, OmpBinaryError> {
        let binary = OmpBinary::resolve(inputs)?;
        probe_version(&binary.path, &binary.version)?;
        Ok(Self { binary })
    }

    /// Return the verified binary.
    pub fn binary(&self) -> &VerifiedOmpBinary {
        &self.binary
    }

    /// Consume the launch and return the verified binary.
    pub fn into_binary(self) -> VerifiedOmpBinary {
        self.binary
    }
}

/// Pinned OMP binary resolver.
#[derive(Debug, Clone, Copy)]
pub struct OmpBinary;

impl OmpBinary {
    /// Resolve and verify the pinned OMP binary for the requested target.
    pub fn resolve(inputs: &ResolutionInputs<'_>) -> Result<VerifiedOmpBinary, OmpBinaryError> {
        if !SUPPORTED_TARGETS.contains(&inputs.target) {
            return Err(OmpBinaryError::UnsupportedTarget {
                target: inputs.target.to_string(),
            });
        }
        let Some(expected) = inputs.manifest.targets.get(inputs.target) else {
            return Err(OmpBinaryError::MissingManifestTarget {
                target: inputs.target.to_string(),
            });
        };
        let executable = executable_name(inputs.target);

        if let Some(override_path) = inputs.override_path {
            let path = absolute(override_path)?;
            return verify_binary(
                &path,
                &inputs.manifest.version,
                &expected.sha256,
                &inputs.manifest.capabilities,
            );
        }

        let mut candidates = Vec::with_capacity(2);
        candidates.push(absolute(
            &inputs
                .tessik_home
                .join("omp")
                .join(&inputs.manifest.version)
                .join(executable),
        )?);
        if let Some(bundled) = bundled_path(inputs.hub_exe, inputs.target, executable) {
            candidates.push(absolute(&bundled)?);
        }

        for (index, candidate) in candidates.iter().enumerate() {
            match verify_binary(
                candidate,
                &inputs.manifest.version,
                &expected.sha256,
                &inputs.manifest.capabilities,
            ) {
                Ok(binary) => return Ok(binary),
                Err(OmpBinaryError::Missing { path }) if index + 1 < candidates.len() => {
                    let _ = path;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("resolution always has at least the managed home candidate")
    }
}

/// Typed OMP binary resolution and verification failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OmpBinaryError {
    /// The requested target triple is not supported by the manifest contract.
    UnsupportedTarget { target: String },
    /// The validated manifest has no entry for a supported target.
    MissingManifestTarget { target: String },
    /// `TESSIK_HOME` is unset and no explicit override was supplied.
    TessikHomeUnset,
    /// No candidate binary exists at the expected path.
    Missing { path: PathBuf },
    /// The candidate could not be inspected, opened, or read.
    Unreadable { path: PathBuf, message: String },
    /// The candidate is a symlink, directory, or other non-regular file.
    NotRegularFile { path: PathBuf },
    /// The candidate is not executable.
    NotExecutable { path: PathBuf },
    /// The candidate is not owned by the current user.
    WrongOwner { path: PathBuf },
    /// The candidate is group- or world-writable (or has a non-owner-only ACL).
    WritableByOthers { path: PathBuf },
    /// The candidate bytes do not match the pinned manifest SHA-256.
    ChecksumMismatch { expected: String, actual: String },
    /// The `--version` process could not run or did not exit successfully.
    VersionProbeFailed { reason: String },
    /// The `--version` output did not exactly match `omp/<pinned version>`.
    VersionMismatch { expected: String, actual: String },
}

impl fmt::Display for OmpBinaryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedTarget { target } => {
                write!(formatter, "unsupported OMP target `{target}`")
            }
            Self::MissingManifestTarget { target } => {
                write!(formatter, "OMP manifest has no entry for target `{target}`")
            }
            Self::TessikHomeUnset => {
                write!(
                    formatter,
                    "TESSIK_HOME is not set and no OMP override was supplied"
                )
            }
            Self::Missing { path } => {
                write!(formatter, "OMP binary not found at {}", path.display())
            }
            Self::Unreadable { path, message } => {
                write!(
                    formatter,
                    "OMP binary {} is unreadable: {message}",
                    path.display()
                )
            }
            Self::NotRegularFile { path } => {
                write!(
                    formatter,
                    "OMP binary {} is not a regular file",
                    path.display()
                )
            }
            Self::NotExecutable { path } => {
                write!(formatter, "OMP binary {} is not executable", path.display())
            }
            Self::WrongOwner { path } => {
                write!(
                    formatter,
                    "OMP binary {} is not owned by the current user",
                    path.display()
                )
            }
            Self::WritableByOthers { path } => {
                write!(
                    formatter,
                    "OMP binary {} is writable by others or lacks owner-only permissions",
                    path.display()
                )
            }
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    formatter,
                    "OMP binary checksum mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::VersionProbeFailed { reason } => {
                write!(formatter, "OMP version probe failed: {reason}")
            }
            Self::VersionMismatch { expected, actual } => {
                write!(
                    formatter,
                    "OMP version mismatch: expected `{expected}`, actual `{actual}`"
                )
            }
        }
    }
}

impl std::error::Error for OmpBinaryError {}

/// Resolve and verify using only `TESSIK_OMP_BIN` and `TESSIK_HOME`.
pub fn resolve_from_env(
    manifest: &OmpManifest,
    hub_exe: &Path,
) -> Result<VerifiedOmpBinary, OmpBinaryError> {
    let Some(target) = current_target() else {
        return Err(OmpBinaryError::UnsupportedTarget {
            target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        });
    };
    let override_path = environment_path("TESSIK_OMP_BIN");
    let tessik_home = match environment_path("TESSIK_HOME") {
        Some(home) => home,
        None if override_path.is_some() => PathBuf::new(),
        None => return Err(OmpBinaryError::TessikHomeUnset),
    };
    OmpBinary::resolve(&ResolutionInputs {
        manifest,
        override_path: override_path.as_deref(),
        tessik_home: &tessik_home,
        hub_exe,
        target,
    })
}

/// Resolve, verify, and probe using only `TESSIK_OMP_BIN` and `TESSIK_HOME`.
pub fn prepare_from_env(
    manifest: &OmpManifest,
    hub_exe: &Path,
) -> Result<OmpLaunch, OmpBinaryError> {
    let binary = resolve_from_env(manifest, hub_exe)?;
    probe_version(&binary.path, &binary.version)?;
    Ok(OmpLaunch { binary })
}

/// Map the current host platform to a supported OMP target triple.
pub fn current_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

fn environment_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn executable_name(target: &str) -> &'static str {
    if target == "x86_64-pc-windows-msvc" {
        "omp.exe"
    } else {
        "omp"
    }
}

fn bundled_path(hub_exe: &Path, target: &str, executable: &str) -> Option<PathBuf> {
    let executable_dir = hub_exe.parent()?;
    if target.ends_with("-apple-darwin") {
        let contents_dir = executable_dir.parent()?;
        Some(
            contents_dir
                .join("Resources")
                .join("omp")
                .join(target)
                .join(executable),
        )
    } else {
        Some(executable_dir.join("omp").join(target).join(executable))
    }
}

fn absolute(path: &Path) -> Result<PathBuf, OmpBinaryError> {
    std::path::absolute(path).map_err(|error| OmpBinaryError::Unreadable {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn verify_binary(
    path: &Path,
    version: &str,
    expected_sha256: &str,
    capabilities: &OmpCapabilities,
) -> Result<VerifiedOmpBinary, OmpBinaryError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(OmpBinaryError::Missing {
                path: path.to_path_buf(),
            });
        }
        Err(error) => {
            return Err(OmpBinaryError::Unreadable {
                path: path.to_path_buf(),
                message: error.to_string(),
            });
        }
    };

    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(OmpBinaryError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }

    verify_platform_metadata(path, &metadata)?;

    let actual = sha256_file(path).map_err(|error| OmpBinaryError::Unreadable {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    if actual != expected_sha256 {
        return Err(OmpBinaryError::ChecksumMismatch {
            expected: expected_sha256.to_string(),
            actual,
        });
    }

    Ok(VerifiedOmpBinary {
        path: path.to_path_buf(),
        version: version.to_string(),
        capabilities: capabilities.clone(),
    })
}

const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_PROBE_POLL_INTERVAL: Duration = Duration::from_millis(10);

struct PipeReader {
    receiver: Receiver<io::Result<Vec<u8>>>,
    handle: JoinHandle<()>,
}

fn probe_version(path: &Path, expected_version: &str) -> Result<(), OmpBinaryError> {
    probe_version_with_timeout(path, expected_version, VERSION_PROBE_TIMEOUT)
}

fn probe_version_with_timeout(
    path: &Path,
    expected_version: &str,
    timeout: Duration,
) -> Result<(), OmpBinaryError> {
    let mut command = Command::new(path);
    command
        .arg("--version")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Script launchers (such as a local Bun-based OMP build) resolve their
    // interpreter through PATH. It is an allowed ambient variable and carries
    // no credentials, so preserve it without inheriting anything else.
    if let Some(path_value) = std::env::var_os("PATH") {
        command.env("PATH", path_value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| OmpBinaryError::VersionProbeFailed {
            reason: format!("failed to run `{} --version`: {error}", path.display()),
        })?;
    let deadline = Instant::now() + timeout;

    // Drain both pipes concurrently so a chatty child cannot block on a full
    // pipe while the parent waits for it to exit.
    let stdout_reader = child.stdout.take().map(spawn_pipe_reader);
    let stderr_reader = child.stderr.take().map(spawn_pipe_reader);

    let status = match wait_for_child(&mut child, deadline) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait();
            // Detach instead of joining: a descendant that inherited the pipe
            // handles could keep them open and defeat the timeout bound.
            drop(stdout_reader);
            drop(stderr_reader);
            return Err(OmpBinaryError::VersionProbeFailed {
                reason: format!(
                    "`{} --version` timed out after {} ms",
                    path.display(),
                    timeout.as_millis()
                ),
            });
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            drop(stdout_reader);
            drop(stderr_reader);
            return Err(OmpBinaryError::VersionProbeFailed {
                reason: format!("failed to wait for `{} --version`: {error}", path.display()),
            });
        }
    };

    // The child exiting does not close pipes inherited by its descendants, so
    // pipe collection shares the same deadline and detaches readers on timeout.
    let stdout = collect_pipe_reader(path, "stdout", stdout_reader, deadline, timeout)?;
    let _ = collect_pipe_reader(path, "stderr", stderr_reader, deadline, timeout)?;

    if !status.success() {
        return Err(OmpBinaryError::VersionProbeFailed {
            reason: format!("`{} --version` exited with {status}", path.display()),
        });
    }
    let stdout = String::from_utf8(stdout).map_err(|_| OmpBinaryError::VersionProbeFailed {
        reason: format!("`{} --version` produced non-UTF-8 output", path.display()),
    })?;
    let actual = stdout.trim_end_matches(['\r', '\n']).to_string();
    let expected = format!("omp/{expected_version}");
    if actual != expected {
        return Err(OmpBinaryError::VersionMismatch { expected, actual });
    }
    Ok(())
}

fn wait_for_child(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(None);
        }
        let remaining = deadline.saturating_duration_since(now);
        thread::sleep(remaining.min(VERSION_PROBE_POLL_INTERVAL));
    }
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut pipe: R) -> PipeReader {
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send(result);
    });
    PipeReader { receiver, handle }
}

fn collect_pipe_reader(
    path: &Path,
    stream: &str,
    reader: Option<PipeReader>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, OmpBinaryError> {
    let Some(PipeReader { receiver, handle }) = reader else {
        return Ok(Vec::new());
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    match receiver.recv_timeout(remaining) {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(error)) => Err(OmpBinaryError::VersionProbeFailed {
            reason: format!(
                "failed to read `{} --version` {stream}: {error}",
                path.display()
            ),
        }),
        Err(RecvTimeoutError::Timeout) => {
            // Dropping `handle` detaches the blocked reader thread instead of
            // letting an inherited pipe handle extend the probe deadline.
            drop(handle);
            Err(OmpBinaryError::VersionProbeFailed {
                reason: format!(
                    "`{} --version` timed out after {} ms waiting for {stream}",
                    path.display(),
                    timeout.as_millis()
                ),
            })
        }
        Err(RecvTimeoutError::Disconnected) => {
            let panicked = handle.join().is_err();
            let reason = if panicked {
                format!(
                    "`{} --version` {stream} reader thread panicked",
                    path.display()
                )
            } else {
                format!(
                    "`{} --version` {stream} reader thread exited without producing output",
                    path.display()
                )
            };
            Err(OmpBinaryError::VersionProbeFailed { reason })
        }
    }
}

// Windows access mask bits that let a non-owner modify the binary or its
// security descriptor. Mirrors the Unix `mode & 0o022` check: read/execute
// ACEs for non-owners are accepted, while any write-capable allow ACE fails.
#[cfg(any(windows, test))]
fn ace_mask_grants_write(mask: u32) -> bool {
    const FILE_WRITE_DATA: u32 = 0x0000_0002;
    const FILE_APPEND_DATA: u32 = 0x0000_0004;
    const FILE_WRITE_EA: u32 = 0x0000_0010;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const WRITE_RIGHTS_MASK: u32 = FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | GENERIC_ALL
        | GENERIC_WRITE;

    mask & WRITE_RIGHTS_MASK != 0
}

// Default Windows security descriptors inherit write-capable allow ACEs for
// SYSTEM and BUILTIN\Administrators from the volume/temp directory. Those are
// trusted OS principals, not "other users", so their write ACEs are accepted;
// only untrusted non-owner write grants are treated as tampering rights.
#[cfg(any(windows, test))]
fn non_owner_allow_ace_is_untrusted_writer(mask: u32, trusted_os_sid: bool) -> bool {
    !trusted_os_sid && ace_mask_grants_write(mask)
}

#[cfg(unix)]
fn verify_platform_metadata(path: &Path, metadata: &fs::Metadata) -> Result<(), OmpBinaryError> {
    use std::os::unix::fs::MetadataExt;
    let current_uid = nix::unistd::geteuid().as_raw();
    check_unix_permissions(path, metadata.uid(), metadata.mode(), current_uid)
}

#[cfg(unix)]
fn check_unix_permissions(
    path: &Path,
    owner_uid: u32,
    mode: u32,
    current_uid: u32,
) -> Result<(), OmpBinaryError> {
    if owner_uid != current_uid {
        return Err(OmpBinaryError::WrongOwner {
            path: path.to_path_buf(),
        });
    }
    if mode & 0o022 != 0 {
        return Err(OmpBinaryError::WritableByOthers {
            path: path.to_path_buf(),
        });
    }
    if mode & 0o100 == 0 {
        return Err(OmpBinaryError::NotExecutable {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

#[cfg(windows)]
fn verify_platform_metadata(path: &Path, metadata: &fs::Metadata) -> Result<(), OmpBinaryError> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(OmpBinaryError::NotRegularFile {
            path: path.to_path_buf(),
        });
    }
    windows_acl::verify_windows_acl(path)?;
    let has_exe_extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if !has_exe_extension {
        return Err(OmpBinaryError::NotExecutable {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn verify_platform_metadata(_path: &Path, _metadata: &fs::Metadata) -> Result<(), OmpBinaryError> {
    Err(OmpBinaryError::UnsupportedTarget {
        target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
    })
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows_acl {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetLengthSid, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser, WELL_KNOWN_SID_TYPE,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use super::OmpBinaryError;

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const SYSTEM_AUDIT_ACE_TYPE: u8 = 2;
    const SYSTEM_ALARM_ACE_TYPE: u8 = 3;
    const INHERIT_ONLY_ACE: u8 = 0x08;
    const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 17;

    /// Trusted OS principals that Windows grants write access to on default
    /// file descriptors (for example inherited Full Control on `%TEMP%`).
    const TRUSTED_OS_SID_TYPES: [WELL_KNOWN_SID_TYPE; 2] =
        [WinLocalSystemSid, WinBuiltinAdministratorsSid];

    pub(super) fn verify_windows_acl(path: &Path) -> Result<(), OmpBinaryError> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(unreadable(
                path,
                "cannot open process token for owner verification",
            ));
        }
        let current_sid = query_current_user_sid(token);
        unsafe {
            CloseHandle(token);
        }
        let mut current_sid = current_sid.map_err(|message| unreadable(path, message))?;
        let current_sid_ptr = current_sid.as_mut_ptr().cast::<c_void>();

        let mut owner_sid: PSID = ptr::null_mut();
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner_sid,
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if status != ERROR_SUCCESS {
            if !descriptor.is_null() {
                unsafe {
                    LocalFree(descriptor as HLOCAL);
                }
            }
            return Err(unreadable(
                path,
                format!("cannot read file security descriptor (error {status})"),
            ));
        }

        let result = (|| {
            if owner_sid.is_null() || unsafe { EqualSid(owner_sid, current_sid_ptr) } == 0 {
                return Err(OmpBinaryError::WrongOwner {
                    path: path.to_path_buf(),
                });
            }
            if dacl.is_null() {
                return Err(OmpBinaryError::WritableByOthers {
                    path: path.to_path_buf(),
                });
            }
            check_dacl(path, dacl, current_sid_ptr)
        })();

        if !descriptor.is_null() {
            unsafe {
                LocalFree(descriptor as HLOCAL);
            }
        }
        result
    }

    fn query_current_user_sid(token: HANDLE) -> Result<Vec<usize>, String> {
        let mut needed = 0u32;
        unsafe {
            GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err("cannot size process token user information".to_string());
        }
        let word_size = std::mem::size_of::<usize>();
        let mut buffer = vec![0usize; (needed as usize).div_ceil(word_size)];
        let mut returned = 0u32;
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut returned,
            )
        } == 0
        {
            return Err("cannot read process token user information".to_string());
        }
        let token_user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        if token_user.User.Sid.is_null() {
            return Err("process token user SID is missing".to_string());
        }
        let sid_length = unsafe { GetLengthSid(token_user.User.Sid) } as usize;
        if sid_length == 0 {
            return Err("process token user SID length is zero".to_string());
        }
        let sid_bytes =
            unsafe { std::slice::from_raw_parts(token_user.User.Sid.cast::<u8>(), sid_length) };
        let mut sid_storage = vec![0usize; sid_length.div_ceil(word_size)];
        unsafe {
            ptr::copy_nonoverlapping(
                sid_bytes.as_ptr(),
                sid_storage.as_mut_ptr().cast::<u8>(),
                sid_length,
            );
        }
        Ok(sid_storage)
    }

    fn check_dacl(path: &Path, dacl: *mut ACL, current_sid: PSID) -> Result<(), OmpBinaryError> {
        let ace_count = unsafe { (*dacl).AceCount };
        for index in 0..u32::from(ace_count) {
            let mut ace_pointer: *mut c_void = ptr::null_mut();
            if unsafe { GetAce(dacl, index, &mut ace_pointer) } == 0 || ace_pointer.is_null() {
                return Err(unreadable(path, "cannot read file ACL entry"));
            }
            let header = unsafe { &*ace_pointer.cast::<ACE_HEADER>() };
            match header.AceType {
                ACCESS_ALLOWED_ACE_TYPE => {
                    let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                    if (header.AceSize as usize) < sid_offset + 8 {
                        return Err(unreadable(path, "malformed file ACL allow entry"));
                    }
                    let sid_pointer =
                        unsafe { ace_pointer.cast::<u8>().add(sid_offset).cast::<c_void>() };
                    let sid_length = unsafe { GetLengthSid(sid_pointer) } as usize;
                    if sid_length == 0 || sid_offset + sid_length > header.AceSize as usize {
                        return Err(unreadable(path, "malformed file ACL SID"));
                    }
                    if unsafe { EqualSid(sid_pointer, current_sid) } == 0
                        && (header.AceFlags & INHERIT_ONLY_ACE) == 0
                    {
                        let allow_ace = unsafe { &*ace_pointer.cast::<ACCESS_ALLOWED_ACE>() };
                        if super::ace_mask_grants_write(allow_ace.Mask) {
                            let trusted_os_sid = TRUSTED_OS_SID_TYPES.iter().any(|sid_type| {
                                (unsafe { IsWellKnownSid(sid_pointer, *sid_type) }) != 0
                            });
                            if super::non_owner_allow_ace_is_untrusted_writer(
                                allow_ace.Mask,
                                trusted_os_sid,
                            ) {
                                return Err(OmpBinaryError::WritableByOthers {
                                    path: path.to_path_buf(),
                                });
                            }
                        }
                    }
                }
                ACCESS_DENIED_ACE_TYPE
                | SYSTEM_AUDIT_ACE_TYPE
                | SYSTEM_ALARM_ACE_TYPE
                | SYSTEM_MANDATORY_LABEL_ACE_TYPE => {}
                _ => {
                    return Err(OmpBinaryError::WritableByOthers {
                        path: path.to_path_buf(),
                    });
                }
            }
        }
        Ok(())
    }

    fn unreadable(path: &Path, message: impl Into<String>) -> OmpBinaryError {
        OmpBinaryError::Unreadable {
            path: path.to_path_buf(),
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ace_mask_write_predicate_matches_contract() {
        // Read/execute-only masks for non-owners must be accepted.
        let read_execute = 0x0000_0001 | 0x0000_0020 | 0x0002_0000 | 0x0010_0000;
        assert!(!ace_mask_grants_write(0));
        assert!(!ace_mask_grants_write(read_execute));

        // Any write-capable right for a non-owner must be rejected.
        for mask in [
            0x0000_0002, // FILE_WRITE_DATA
            0x0000_0004, // FILE_APPEND_DATA
            0x0000_0010, // FILE_WRITE_EA
            0x0000_0100, // FILE_WRITE_ATTRIBUTES
            0x0001_0000, // DELETE
            0x0004_0000, // WRITE_DAC
            0x0008_0000, // WRITE_OWNER
            0x1000_0000, // GENERIC_ALL
            0x4000_0000, // GENERIC_WRITE
            read_execute | 0x0000_0002,
        ] {
            assert!(ace_mask_grants_write(mask), "mask {mask:#010x}");
        }
    }

    #[test]
    fn trusted_os_sid_write_aces_are_accepted_but_other_writers_refused() {
        let write_mask = 0x0000_0002;
        let read_execute = 0x0000_0001 | 0x0000_0020;

        // Inherited write ACEs for SYSTEM/Administrators are expected on
        // default Windows files and must not trigger WritableByOthers.
        assert!(!non_owner_allow_ace_is_untrusted_writer(write_mask, true));
        assert!(!non_owner_allow_ace_is_untrusted_writer(0x1000_0000, true));

        // Any other non-owner SID with write rights must still be rejected.
        assert!(non_owner_allow_ace_is_untrusted_writer(write_mask, false));
        assert!(non_owner_allow_ace_is_untrusted_writer(0x4000_0000, false));

        // Read/execute-only ACEs remain acceptable for all non-owners.
        assert!(!non_owner_allow_ace_is_untrusted_writer(
            read_execute,
            false
        ));
    }

    #[cfg(unix)]
    #[test]
    fn wrong_owner_refusal_is_deterministic_without_foreign_fixture() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("current-owner-omp");
        fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let metadata = fs::symlink_metadata(&path).unwrap();
        let owner_uid = metadata.uid();
        let other_uid = owner_uid.wrapping_add(1);

        let error = check_unix_permissions(&path, owner_uid, metadata.mode(), other_uid)
            .expect_err("mismatched owner uid must be refused");
        assert_eq!(error, OmpBinaryError::WrongOwner { path: path.clone() });
        assert!(
            error
                .to_string()
                .contains("is not owned by the current user"),
            "unexpected WrongOwner display: {error}"
        );
        // Ownership refusal takes precedence over later mode checks.
        assert_eq!(
            check_unix_permissions(&path, owner_uid, 0o777, other_uid),
            Err(OmpBinaryError::WrongOwner { path })
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_permission_checks_match_contract() {
        let path = Path::new("/tmp/omp");
        assert_eq!(
            check_unix_permissions(path, 1000, 0o700, 0),
            Err(OmpBinaryError::WrongOwner {
                path: path.to_path_buf()
            })
        );
        assert_eq!(
            check_unix_permissions(path, 0, 0o720, 0),
            Err(OmpBinaryError::WritableByOthers {
                path: path.to_path_buf()
            })
        );
        assert_eq!(
            check_unix_permissions(path, 0, 0o702, 0),
            Err(OmpBinaryError::WritableByOthers {
                path: path.to_path_buf()
            })
        );
        assert_eq!(
            check_unix_permissions(path, 0, 0o600, 0),
            Err(OmpBinaryError::NotExecutable {
                path: path.to_path_buf()
            })
        );
        assert_eq!(check_unix_permissions(path, 0, 0o700, 0), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn version_probe_timeout_kills_child_and_fails_typed() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("slow-omp");
        fs::write(&script, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        let started = Instant::now();
        let error = probe_version_with_timeout(&script, "18.12.6", Duration::from_millis(100))
            .expect_err("slow probe must time out");
        assert!(
            matches!(error, OmpBinaryError::VersionProbeFailed { .. }),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout was not bounded"
        );
    }

    #[cfg(unix)]
    #[test]
    fn version_probe_times_out_when_descendant_holds_pipes_open() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("pipe-leaking-omp");
        let pid_path = dir.path().join("descendant.pid");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\n/bin/sleep 30 &\necho $! > '{}'\nprintf 'omp/18.12.6\\n'\nexit 0\n",
                pid_path.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        let started = Instant::now();
        let error = probe_version_with_timeout(&script, "18.12.6", Duration::from_millis(150))
            .expect_err("probe must not wait forever on inherited pipe handles");

        // Clean up the descendant that kept the pipe handles open.
        if let Ok(text) = fs::read_to_string(&pid_path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
        }

        assert!(
            matches!(error, OmpBinaryError::VersionProbeFailed { .. }),
            "{error:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "probe was not bounded by the timeout"
        );
    }
}
