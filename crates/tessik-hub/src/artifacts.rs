//! Content-addressed artifact storage over the Hub home and durable record.
//!
//! Blobs live under `<home>/artifacts/<sha256[0..2]>/<sha256>` and are
//! immutable; only metadata is stored in SQLite.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};
use tessik_core::{
    ARTIFACT_GC_GRACE_MS, Artifact, NewArtifact, new_artifact_id, validate_artifact,
};
use tessik_store::{Store, StoreError};

use crate::error::HubError;
use crate::home;

/// Prefix of in-progress artifact temp files in the artifact tree.
const TEMP_FILE_PREFIX: &str = ".artifact.tmp-";

/// Artifact metadata together with its digest-verified bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArtifact {
    pub metadata: Artifact,
    pub bytes: Vec<u8>,
}

/// Artifact metadata together with one digest-verified inclusive byte range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArtifactRange {
    pub metadata: Artifact,
    pub start: u64,
    pub end_inclusive: u64,
    pub total_bytes: u64,
    pub bytes: Vec<u8>,
}

/// Summary of one artifact garbage-collection pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Blob files removed from the content-addressed store.
    pub removed_blobs: usize,
    /// Artifact metadata rows removed from the durable record.
    pub removed_metadata: usize,
    /// Orphan temp files removed from the artifact tree.
    pub removed_temp_files: usize,
}

/// Cloneable handle to the Hub artifact store.
#[derive(Clone)]
pub struct ArtifactStore {
    home: PathBuf,
    store: Store,
}

impl ArtifactStore {
    /// Create a store backed by `home` and the durable record `store`.
    pub fn new(home: impl Into<PathBuf>, store: Store) -> Self {
        Self {
            home: home.into(),
            store,
        }
    }

    /// Root directory holding content-addressed artifact blobs.
    pub fn artifacts_dir(&self) -> PathBuf {
        self.home.join("artifacts")
    }

    /// Exact path of the blob for `sha256`.
    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        let prefix = sha256.get(..2).unwrap_or(sha256);
        self.artifacts_dir().join(prefix).join(sha256)
    }

    /// Store `bytes` as an immutable artifact and return its metadata.
    pub fn put(
        &self,
        bytes: &[u8],
        media_type: &str,
        original_filename: &str,
        created_at_ms: i64,
    ) -> Result<Artifact, HubError> {
        let sha256 = sha256_hex(bytes);
        let byte_size = i64::try_from(bytes.len())
            .map_err(|_| HubError::ArtifactInvalid("artifact is too large"))?;
        let artifact = NewArtifact {
            id: new_artifact_id(),
            sha256: sha256.clone(),
            byte_size,
            media_type: media_type.to_string(),
            original_filename: original_filename.to_string(),
            created_at_ms,
        };
        validate_artifact(&artifact).map_err(|error| HubError::ArtifactInvalid(error.message()))?;
        self.ensure_prefix_dir(&sha256)?;
        if let Some(existing) = self.artifact_by_sha256(&sha256)? {
            self.ensure_existing_blob(&sha256, bytes)?;
            return Ok(existing);
        }
        let install = self.install_blob(&sha256, bytes)?;
        match self.store.insert_artifact(artifact) {
            Ok(artifact) => Ok(artifact),
            Err(StoreError::Conflict) => self.artifact_by_sha256(&sha256)?.ok_or(HubError::Store(
                "artifact metadata conflict without existing artifact".to_string(),
            )),
            Err(_) => {
                if install == BlobInstall::Installed {
                    self.cleanup_unreferenced_blob(&sha256, bytes);
                }
                Err(HubError::Store(
                    "writing artifact metadata failed".to_string(),
                ))
            }
        }
    }

    /// Read artifact metadata by id without touching the blob.
    pub fn metadata_by_id(&self, artifact_id: &str) -> Result<Artifact, HubError> {
        self.store
            .artifact_by_id(artifact_id)
            .map_err(|_| HubError::Store("reading artifact metadata failed".to_string()))?
            .ok_or(HubError::ArtifactNotFound(
                "artifact metadata was not found",
            ))
    }

    /// Read the exact bytes of an artifact by id after verifying its digest.
    pub fn read_by_id(&self, artifact_id: &str) -> Result<Vec<u8>, HubError> {
        self.read_verified_by_id(artifact_id).map(|read| read.bytes)
    }

    /// Read artifact metadata and its complete digest-verified bytes.
    pub fn read_verified_by_id(&self, artifact_id: &str) -> Result<VerifiedArtifact, HubError> {
        let metadata = self.metadata_by_id(artifact_id)?;
        let bytes = self.read_verified_blob(&metadata)?;
        Ok(VerifiedArtifact { metadata, bytes })
    }

    /// Read artifact metadata and a digest-verified inclusive byte range.
    ///
    /// The complete blob is verified before any byte range is returned. An
    /// inverted or out-of-bounds range fails as [`HubError::ArtifactInvalid`].
    pub fn read_verified_range_by_id(
        &self,
        artifact_id: &str,
        start: u64,
        end_inclusive: u64,
    ) -> Result<VerifiedArtifactRange, HubError> {
        let VerifiedArtifact {
            metadata,
            mut bytes,
        } = self.read_verified_by_id(artifact_id)?;
        let total_bytes = u64::try_from(bytes.len())
            .map_err(|_| HubError::ArtifactCorrupt("artifact blob is too large"))?;
        if start > end_inclusive || end_inclusive >= total_bytes {
            return Err(HubError::ArtifactInvalid(
                "artifact byte range is not satisfiable",
            ));
        }
        let start_usize = usize::try_from(start)
            .map_err(|_| HubError::ArtifactInvalid("artifact byte range is not satisfiable"))?;
        let end_usize = usize::try_from(end_inclusive)
            .map_err(|_| HubError::ArtifactInvalid("artifact byte range is not satisfiable"))?;
        bytes.truncate(end_usize + 1);
        bytes.drain(..start_usize);
        Ok(VerifiedArtifactRange {
            metadata,
            start,
            end_inclusive,
            total_bytes,
            bytes,
        })
    }

    fn read_verified_blob(&self, artifact: &Artifact) -> Result<Vec<u8>, HubError> {
        if !is_cas_blob_name(&artifact.sha256) {
            return Err(HubError::ArtifactCorrupt(
                "artifact metadata has an invalid digest",
            ));
        }
        if artifact.byte_size < 0 {
            return Err(HubError::ArtifactCorrupt(
                "artifact metadata has an invalid size",
            ));
        }
        let path = self.blob_path(&artifact.sha256);
        if !home::file_exists_check(&path).map_err(map_home_error)? {
            return Err(HubError::ArtifactNotFound("artifact blob was not found"));
        }
        let bytes = fs::read(&path).map_err(|err| HubError::ArtifactIo {
            context: "reading artifact blob",
            source: err,
        })?;
        let actual_size = i64::try_from(bytes.len())
            .map_err(|_| HubError::ArtifactCorrupt("artifact blob is too large"))?;
        if actual_size != artifact.byte_size {
            return Err(HubError::ArtifactCorrupt(
                "artifact blob size does not match its recorded metadata",
            ));
        }
        if sha256_hex(&bytes) != artifact.sha256 {
            return Err(HubError::ArtifactCorrupt(
                "artifact blob does not match its recorded digest",
            ));
        }
        Ok(bytes)
    }

    /// Recursively remove orphan artifact temp files under the artifacts
    /// directory, returning how many were removed.
    ///
    /// A missing artifacts directory is treated as empty. Symlinks and
    /// non-directory paths where the artifacts directory is expected fail
    /// closed without touching their targets.
    pub fn cleanup_orphan_temp_files(&self) -> Result<usize, HubError> {
        let mut removed = 0;
        for entry in self.scan_artifact_tree()? {
            if let ArtifactEntry::TempFile { path, .. } = entry {
                remove_file_if_present(&path, "removing artifact temp file", || removed += 1)?;
            }
        }
        Ok(removed)
    }

    /// Delete unreferenced artifact metadata and blobs past the grace period,
    /// plus metadata-less blobs and temp files old enough to be abandoned.
    ///
    /// `now_ms` is UTC epoch milliseconds. Unreferenced metadata created
    /// strictly before `now_ms - ARTIFACT_GC_GRACE_MS` is removed; artifacts
    /// with links or created at or after the cutoff are retained.
    pub fn collect_garbage(&self, now_ms: i64) -> Result<GcReport, HubError> {
        let cutoff = now_ms.saturating_sub(ARTIFACT_GC_GRACE_MS);
        let mut report = GcReport::default();
        // Scan before mutating anything so unsafe paths fail closed without
        // deleting metadata or touching symlink targets.
        let entries = self.scan_artifact_tree()?;

        let stale = self
            .store
            .unreferenced_artifacts_before(cutoff)
            .map_err(|_| HubError::Store("reading artifact metadata failed".to_string()))?;
        for artifact in stale {
            let deleted = self
                .store
                .delete_artifact(&artifact.id)
                .map_err(|_| HubError::Store("deleting artifact metadata failed".to_string()))?;
            if !deleted {
                continue;
            }
            report.removed_metadata += 1;
            // A concurrent identical put may re-create metadata for the same
            // digest after deletion; retain its blob in that case.
            if self.artifact_by_sha256(&artifact.sha256)?.is_some() {
                continue;
            }
            let path = self.blob_path(&artifact.sha256);
            if home::file_exists_check(&path).map_err(map_home_error)? {
                remove_file_if_present(&path, "removing artifact blob", || {
                    report.removed_blobs += 1
                })?;
            }
        }

        for entry in entries {
            match entry {
                ArtifactEntry::TempFile { path, mtime_ms } if mtime_ms < cutoff => {
                    remove_file_if_present(&path, "removing artifact temp file", || {
                        report.removed_temp_files += 1
                    })?;
                }
                ArtifactEntry::CasBlob {
                    sha256,
                    path,
                    mtime_ms,
                } if mtime_ms < cutoff && self.artifact_by_sha256(&sha256)?.is_none() => {
                    remove_file_if_present(&path, "removing artifact blob", || {
                        report.removed_blobs += 1
                    })?;
                }
                _ => {}
            }
        }
        Ok(report)
    }

    fn scan_artifact_tree(&self) -> Result<Vec<ArtifactEntry>, HubError> {
        let artifacts_dir = self.artifacts_dir();
        match fs::symlink_metadata(&artifacts_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(HubError::ArtifactUnsafePath);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(artifact_io("inspecting artifact directory", err)),
        }

        let mut entries = Vec::new();
        let mut stack = vec![(artifacts_dir, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let read_dir = match fs::read_dir(&dir) {
                Ok(read_dir) => read_dir,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(artifact_io("reading artifact directory", err)),
            };
            for entry in read_dir {
                let entry = entry.map_err(|err| artifact_io("reading artifact directory", err))?;
                let path = entry.path();
                let meta = match fs::symlink_metadata(&path) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(artifact_io("inspecting artifact entry", err)),
                };
                if meta.file_type().is_symlink() {
                    return Err(HubError::ArtifactUnsafePath);
                }
                if meta.is_dir() {
                    stack.push((path, depth + 1));
                    continue;
                }
                if !meta.is_file() {
                    return Err(HubError::ArtifactUnsafePath);
                }
                let file_name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
                let Some(file_name) = file_name else {
                    continue;
                };
                if depth == 0 && is_prefix_dir_name(&file_name) {
                    return Err(HubError::ArtifactUnsafePath);
                }
                let mtime_ms = modified_time_ms(&meta)?;
                if file_name.starts_with(TEMP_FILE_PREFIX) {
                    entries.push(ArtifactEntry::TempFile { path, mtime_ms });
                } else if depth == 1
                    && is_cas_blob_name(&file_name)
                    && dir.file_name().and_then(|name| name.to_str()) == Some(&file_name[..2])
                {
                    entries.push(ArtifactEntry::CasBlob {
                        sha256: file_name,
                        path,
                        mtime_ms,
                    });
                }
            }
        }
        Ok(entries)
    }

    fn ensure_prefix_dir(&self, sha256: &str) -> Result<(), HubError> {
        home::ensure_home(&self.home).map_err(map_home_error)?;
        home::ensure_owned_dir(&self.artifacts_dir()).map_err(map_home_error)?;
        let prefix = sha256.get(..2).unwrap_or(sha256);
        home::ensure_owned_dir(&self.artifacts_dir().join(prefix)).map_err(map_home_error)
    }

    fn artifact_by_sha256(&self, sha256: &str) -> Result<Option<Artifact>, HubError> {
        self.store
            .artifact_by_sha256(sha256)
            .map_err(|_| HubError::Store("reading artifact metadata failed".to_string()))
    }

    fn ensure_existing_blob(&self, sha256: &str, bytes: &[u8]) -> Result<(), HubError> {
        let path = self.blob_path(sha256);
        if home::file_exists_check(&path).map_err(map_home_error)? {
            self.reuse_existing_blob(&path, bytes)
        } else {
            self.install_blob(sha256, bytes).map(|_| ())
        }
    }

    fn reuse_existing_blob(&self, path: &std::path::Path, bytes: &[u8]) -> Result<(), HubError> {
        let existing = fs::read(path).map_err(|err| HubError::ArtifactIo {
            context: "reading artifact blob",
            source: err,
        })?;
        if existing != bytes {
            return Err(HubError::ArtifactConflict(
                "existing artifact blob has different content",
            ));
        }
        home::enforce_file_mode(path, 0o600).map_err(map_home_error)
    }

    fn install_blob(&self, sha256: &str, bytes: &[u8]) -> Result<BlobInstall, HubError> {
        let final_path = self.blob_path(sha256);
        if home::file_exists_check(&final_path).map_err(map_home_error)? {
            self.reuse_existing_blob(&final_path, bytes)?;
            return Ok(BlobInstall::AlreadyPresent);
        }
        let prefix_dir = final_path
            .parent()
            .ok_or(HubError::ArtifactInvalid("artifact path has no parent"))?
            .to_path_buf();
        let suffix = home::random_suffix().map_err(map_home_error)?;
        let temp_path =
            prefix_dir.join(format!("{TEMP_FILE_PREFIX}{}-{suffix}", std::process::id()));
        let result = (|| -> Result<BlobInstall, HubError> {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&temp_path)
                .map_err(|err| HubError::ArtifactIo {
                    context: "creating artifact temp file",
                    source: err,
                })?;
            let write_result = (|| -> Result<(), HubError> {
                home::enforce_file_mode(&temp_path, 0o600).map_err(map_home_error)?;
                file.write_all(bytes).map_err(|err| HubError::ArtifactIo {
                    context: "writing artifact blob",
                    source: err,
                })?;
                file.sync_all().map_err(|err| HubError::ArtifactIo {
                    context: "syncing artifact blob",
                    source: err,
                })
            })();
            drop(file);
            write_result?;
            if home::file_exists_check(&final_path).map_err(map_home_error)? {
                self.reuse_existing_blob(&final_path, bytes)?;
                fs::remove_file(&temp_path).map_err(|err| HubError::ArtifactIo {
                    context: "removing artifact temp file",
                    source: err,
                })?;
                return Ok(BlobInstall::AlreadyPresent);
            }
            fs::rename(&temp_path, &final_path).map_err(|err| HubError::ArtifactIo {
                context: "installing artifact blob",
                source: err,
            })?;
            if let Err(err) = home::enforce_file_mode(&final_path, 0o600).map_err(map_home_error) {
                let _ = fs::remove_file(&final_path);
                return Err(err);
            }
            Ok(BlobInstall::Installed)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    fn cleanup_unreferenced_blob(&self, sha256: &str, bytes: &[u8]) {
        if !matches!(self.store.artifact_by_sha256(sha256), Ok(None)) {
            return;
        }
        let path = self.blob_path(sha256);
        if matches!(home::file_exists_check(&path), Ok(true))
            && fs::read(&path).is_ok_and(|existing| existing == bytes)
        {
            let _ = fs::remove_file(&path);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlobInstall {
    Installed,
    AlreadyPresent,
}

enum ArtifactEntry {
    TempFile {
        path: PathBuf,
        mtime_ms: i64,
    },
    CasBlob {
        sha256: String,
        path: PathBuf,
        mtime_ms: i64,
    },
}

fn modified_time_ms(meta: &fs::Metadata) -> Result<i64, HubError> {
    let modified = meta
        .modified()
        .map_err(|err| artifact_io("reading artifact modification time", err))?;
    Ok(match modified.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    })
}

fn is_lowercase_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn is_prefix_dir_name(name: &str) -> bool {
    name.len() == 2 && name.bytes().all(is_lowercase_hex)
}

fn is_cas_blob_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(is_lowercase_hex)
}

fn remove_file_if_present(
    path: &Path,
    context: &'static str,
    on_removed: impl FnOnce(),
) -> Result<(), HubError> {
    match fs::remove_file(path) {
        Ok(()) => {
            on_removed();
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(artifact_io(context, err)),
    }
}

fn artifact_io(context: &'static str, source: std::io::Error) -> HubError {
    HubError::ArtifactIo { context, source }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn map_home_error(error: HubError) -> HubError {
    match error {
        HubError::UnsafePath { .. } => HubError::ArtifactUnsafePath,
        HubError::Io { source, .. } => HubError::ArtifactIo {
            context: "artifact storage I/O failed",
            source,
        },
        other => other,
    }
}
