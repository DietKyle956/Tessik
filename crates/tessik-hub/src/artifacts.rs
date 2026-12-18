//! Content-addressed artifact storage over the Hub home and durable record.
//!
//! Blobs live under `<home>/artifacts/<sha256[0..2]>/<sha256>` and are
//! immutable; only metadata is stored in SQLite.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use tessik_store::{Artifact, NewArtifact, Store, StoreError};

use crate::error::HubError;
use crate::home;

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
        if media_type.is_empty() {
            return Err(HubError::ArtifactInvalid(
                "artifact media type must not be empty",
            ));
        }
        if original_filename.is_empty() {
            return Err(HubError::ArtifactInvalid(
                "artifact original filename must not be empty",
            ));
        }
        if created_at_ms < 0 {
            return Err(HubError::ArtifactInvalid(
                "artifact timestamp must not be negative",
            ));
        }
        let sha256 = sha256_hex(bytes);
        let byte_size = i64::try_from(bytes.len())
            .map_err(|_| HubError::ArtifactInvalid("artifact is too large"))?;
        self.ensure_prefix_dir(&sha256)?;
        if let Some(existing) = self.artifact_by_sha256(&sha256)? {
            self.ensure_existing_blob(&sha256, bytes)?;
            return Ok(existing);
        }
        let install = self.install_blob(&sha256, bytes)?;
        match self.store.insert_artifact(NewArtifact {
            sha256: sha256.clone(),
            byte_size,
            media_type: media_type.to_string(),
            original_filename: original_filename.to_string(),
            created_at_ms,
        }) {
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

    /// Read the exact bytes of an artifact by id.
    pub fn read_by_id(&self, artifact_id: &str) -> Result<Vec<u8>, HubError> {
        let artifact = self
            .store
            .artifact_by_id(artifact_id)
            .map_err(|_| HubError::Store("reading artifact metadata failed".to_string()))?
            .ok_or(HubError::ArtifactNotFound(
                "artifact metadata was not found",
            ))?;
        let path = self.blob_path(&artifact.sha256);
        if !home::file_exists_check(&path).map_err(map_home_error)? {
            return Err(HubError::ArtifactNotFound("artifact blob was not found"));
        }
        let bytes = fs::read(&path).map_err(|err| HubError::ArtifactIo {
            context: "reading artifact blob",
            source: err,
        })?;
        if sha256_hex(&bytes) != artifact.sha256 {
            return Err(HubError::ArtifactCorrupt(
                "artifact blob does not match its recorded digest",
            ));
        }
        Ok(bytes)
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
        let temp_path = prefix_dir.join(format!(".artifact.tmp-{}-{suffix}", std::process::id()));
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
