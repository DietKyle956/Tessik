//! Artifact domain types, validation, and identifier generation.

use uuid::Uuid;

/// Artifact metadata to persist in the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewArtifact {
    pub id: String,
    pub sha256: String,
    pub byte_size: i64,
    pub media_type: String,
    pub original_filename: String,
    pub created_at_ms: i64,
}

/// Artifact metadata read back from the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub id: String,
    pub sha256: String,
    pub byte_size: i64,
    pub media_type: String,
    pub original_filename: String,
    pub created_at_ms: i64,
}

/// Link between an artifact and the record that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactLink {
    pub artifact_id: String,
    pub owner_type: String,
    pub owner_id: String,
    pub role: String,
}

/// Validation failure for artifact metadata or links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactValidationError {
    /// The artifact identifier was empty.
    EmptyId,
    /// The sha256 digest was not 64 lowercase hex characters.
    InvalidSha256,
    /// The byte size was negative.
    NegativeByteSize,
    /// The media type was empty.
    EmptyMediaType,
    /// The original filename was empty.
    EmptyOriginalFilename,
    /// The creation timestamp was negative.
    NegativeCreatedAt,
    /// The link's artifact identifier was empty.
    EmptyLinkArtifactId,
    /// The link's owner type was empty.
    EmptyLinkOwnerType,
    /// The link's owner identifier was empty.
    EmptyLinkOwnerId,
    /// The link's role was empty.
    EmptyLinkRole,
}

impl ArtifactValidationError {
    /// Human-readable message for this validation failure.
    pub fn message(self) -> &'static str {
        match self {
            ArtifactValidationError::EmptyId => "artifact id must not be empty",
            ArtifactValidationError::InvalidSha256 => {
                "artifact sha256 must be 64 lowercase hex characters"
            }
            ArtifactValidationError::NegativeByteSize => "artifact byte size must not be negative",
            ArtifactValidationError::EmptyMediaType => "artifact media type must not be empty",
            ArtifactValidationError::EmptyOriginalFilename => {
                "artifact original filename must not be empty"
            }
            ArtifactValidationError::NegativeCreatedAt => "artifact timestamp must not be negative",
            ArtifactValidationError::EmptyLinkArtifactId => "artifact link id must not be empty",
            ArtifactValidationError::EmptyLinkOwnerType => {
                "artifact link owner type must not be empty"
            }
            ArtifactValidationError::EmptyLinkOwnerId => "artifact link owner id must not be empty",
            ArtifactValidationError::EmptyLinkRole => "artifact link role must not be empty",
        }
    }
}

impl std::fmt::Display for ArtifactValidationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ArtifactValidationError {}

/// Generate a new artifact identifier as a UUIDv7 string.
pub fn new_artifact_id() -> String {
    Uuid::now_v7().to_string()
}

/// Validate artifact metadata before persistence.
pub fn validate_artifact(artifact: &NewArtifact) -> Result<(), ArtifactValidationError> {
    if artifact.id.is_empty() {
        return Err(ArtifactValidationError::EmptyId);
    }
    let valid_sha256 = artifact.sha256.len() == 64
        && artifact
            .sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid_sha256 {
        return Err(ArtifactValidationError::InvalidSha256);
    }
    if artifact.byte_size < 0 {
        return Err(ArtifactValidationError::NegativeByteSize);
    }
    if artifact.media_type.is_empty() {
        return Err(ArtifactValidationError::EmptyMediaType);
    }
    if artifact.original_filename.is_empty() {
        return Err(ArtifactValidationError::EmptyOriginalFilename);
    }
    if artifact.created_at_ms < 0 {
        return Err(ArtifactValidationError::NegativeCreatedAt);
    }
    Ok(())
}

/// Validate an artifact link before persistence.
pub fn validate_artifact_link(link: &ArtifactLink) -> Result<(), ArtifactValidationError> {
    if link.artifact_id.is_empty() {
        return Err(ArtifactValidationError::EmptyLinkArtifactId);
    }
    if link.owner_type.is_empty() {
        return Err(ArtifactValidationError::EmptyLinkOwnerType);
    }
    if link.owner_id.is_empty() {
        return Err(ArtifactValidationError::EmptyLinkOwnerId);
    }
    if link.role.is_empty() {
        return Err(ArtifactValidationError::EmptyLinkRole);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn valid_artifact() -> NewArtifact {
        NewArtifact {
            id: "0195f5a0-0000-7000-8000-000000000001".to_string(),
            sha256: "a".repeat(64),
            byte_size: 0,
            media_type: "text/plain".to_string(),
            original_filename: "report.txt".to_string(),
            created_at_ms: 0,
        }
    }

    fn valid_link() -> ArtifactLink {
        ArtifactLink {
            artifact_id: "artifact-id".to_string(),
            owner_type: "task".to_string(),
            owner_id: "task-id".to_string(),
            role: "evidence".to_string(),
        }
    }

    #[test]
    fn valid_artifact_and_link_pass_validation() {
        assert_eq!(validate_artifact(&valid_artifact()), Ok(()));
        assert_eq!(validate_artifact_link(&valid_link()), Ok(()));
    }

    #[test]
    fn artifact_validation_rejects_each_invalid_field() {
        let cases = [
            (
                NewArtifact {
                    id: String::new(),
                    ..valid_artifact()
                },
                ArtifactValidationError::EmptyId,
            ),
            (
                NewArtifact {
                    sha256: "a".repeat(63),
                    ..valid_artifact()
                },
                ArtifactValidationError::InvalidSha256,
            ),
            (
                NewArtifact {
                    sha256: "A".repeat(64),
                    ..valid_artifact()
                },
                ArtifactValidationError::InvalidSha256,
            ),
            (
                NewArtifact {
                    sha256: "g".repeat(64),
                    ..valid_artifact()
                },
                ArtifactValidationError::InvalidSha256,
            ),
            (
                NewArtifact {
                    byte_size: -1,
                    ..valid_artifact()
                },
                ArtifactValidationError::NegativeByteSize,
            ),
            (
                NewArtifact {
                    media_type: String::new(),
                    ..valid_artifact()
                },
                ArtifactValidationError::EmptyMediaType,
            ),
            (
                NewArtifact {
                    original_filename: String::new(),
                    ..valid_artifact()
                },
                ArtifactValidationError::EmptyOriginalFilename,
            ),
            (
                NewArtifact {
                    created_at_ms: -1,
                    ..valid_artifact()
                },
                ArtifactValidationError::NegativeCreatedAt,
            ),
        ];
        for (artifact, expected) in cases {
            assert_eq!(validate_artifact(&artifact), Err(expected));
            assert!(!expected.message().is_empty());
        }
    }

    #[test]
    fn artifact_link_validation_rejects_each_empty_field() {
        let cases = [
            (
                ArtifactLink {
                    artifact_id: String::new(),
                    ..valid_link()
                },
                ArtifactValidationError::EmptyLinkArtifactId,
            ),
            (
                ArtifactLink {
                    owner_type: String::new(),
                    ..valid_link()
                },
                ArtifactValidationError::EmptyLinkOwnerType,
            ),
            (
                ArtifactLink {
                    owner_id: String::new(),
                    ..valid_link()
                },
                ArtifactValidationError::EmptyLinkOwnerId,
            ),
            (
                ArtifactLink {
                    role: String::new(),
                    ..valid_link()
                },
                ArtifactValidationError::EmptyLinkRole,
            ),
        ];
        for (link, expected) in cases {
            assert_eq!(validate_artifact_link(&link), Err(expected));
        }
    }

    #[test]
    fn new_artifact_id_is_a_unique_uuidv7_string() {
        let mut seen = BTreeSet::new();
        for _ in 0..64 {
            let id = new_artifact_id();
            let parsed = Uuid::parse_str(&id).expect("artifact id parses as a UUID");
            assert_eq!(parsed.get_version_num(), 7);
            assert_eq!(parsed.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(id.as_bytes()[14], b'7');
            assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
            assert!(seen.insert(id), "artifact ids must be unique");
        }
    }
}
