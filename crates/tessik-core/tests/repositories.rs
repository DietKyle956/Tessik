//! Pure Repository validation matrix per ADR 0012 and the TES-26 testing
//! decisions: branch and risky-path glob grammar, list bounds and uniqueness,
//! local-kind create/update validation, personal-lock refusals, and the
//! additive `missing_branch` and `conflict` error shapes.

use std::error::Error;

use tessik_contract::{
    CreateRepository, ErrorCode, ErrorDetails, ProjectKind, RepoCheck, Repository, RepositoryKind,
    UpdateRepository,
};
use tessik_core::{
    MAX_CHECKS, MAX_REQUIRED_CHECKS, MAX_RISKY_PATHS, RepositoryValidationError,
    ValidatedNewRepository, ValidatedRepositoryUpdate, new_repository_id, validate_branch_name,
    validate_checks, validate_create_repository, validate_remove_repository,
    validate_required_checks, validate_risky_glob, validate_risky_paths,
    validate_set_project_default_repo, validate_update_repository,
};

const PROJECT_ID: &str = "0190d8f0-0000-7000-8000-000000000003";
const REPO_ID: &str = "0190d8f0-0000-7000-8000-000000000310";
// `Path::is_absolute` requires a drive prefix on Windows and a leading slash
// on Unix, so valid local-path fixtures must be absolute on every platform.
#[cfg(windows)]
const LOCAL_PATH: &str = r"C:\citizen\projects\acme-app";
#[cfg(not(windows))]
const LOCAL_PATH: &str = "/home/citizen/projects/acme-app";

fn check(name: &str, command: &str) -> RepoCheck {
    RepoCheck {
        name: name.to_string(),
        command: command.to_string(),
    }
}

fn create_input() -> CreateRepository {
    CreateRepository {
        project_id: PROJECT_ID.to_string(),
        name: "acme-app".to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some(LOCAL_PATH.to_string()),
        integration_branch: Some("working".to_string()),
        release_branch: None,
        checks: Some(vec![check("unit", "cargo test -p acme-core")]),
        github_required_checks: Some(vec![]),
        risky_paths: Some(vec![".github/workflows/**".to_string()]),
    }
}

fn current_repository() -> Repository {
    Repository {
        id: REPO_ID.to_string(),
        project_id: PROJECT_ID.to_string(),
        name: "acme-app".to_string(),
        kind: RepositoryKind::Local,
        github_slug: None,
        github_remote_url: None,
        local_path: Some(LOCAL_PATH.to_string()),
        integration_branch: "working".to_string(),
        release_branch: None,
        checks: vec![check("unit", "cargo test -p acme-core")],
        github_required_checks: vec![],
        risky_paths: vec![".github/workflows/**".to_string()],
    }
}

fn update_input() -> UpdateRepository {
    UpdateRepository {
        repo_id: REPO_ID.to_string(),
        name: "acme-app-renamed".to_string(),
        integration_branch: "main".to_string(),
        release_branch: Some("release".to_string()),
        checks: vec![check("unit", "cargo test -p acme-core")],
        github_required_checks: vec!["CI / build".to_string()],
        risky_paths: vec![
            ".github/workflows/**".to_string(),
            "**/migrations/**".to_string(),
        ],
    }
}

// --- Identifier generation --------------------------------------------------

#[test]
fn new_repository_id_is_lowercase_uuid_v7() {
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..64 {
        let id = new_repository_id();
        assert_eq!(id, id.to_ascii_lowercase());
        let parsed = uuid::Uuid::parse_str(&id).expect("repository id parses as a UUID");
        assert_eq!(parsed.get_version_num(), 7);
        assert!(seen.insert(id), "repository ids must be unique");
    }
}

// --- Branch-name grammar ----------------------------------------------------

#[test]
fn branch_name_grammar_accepts_common_branches() {
    for branch in [
        "working",
        "main",
        "release/1.0",
        "feature/foo_bar",
        "v1.2.3",
        "a.b",
        "release-2026",
        "foo/bar/baz",
        "hotfix_123",
    ] {
        assert!(
            validate_branch_name(branch),
            "branch {branch:?} should be accepted"
        );
    }
}

#[test]
fn branch_name_grammar_rejects_git_unsafe_forms() {
    for branch in [
        "",
        " ",
        " working",
        "working ",
        "work ing",
        "work\tday",
        "work\n",
        "work\r",
        "-working",
        "foo~1",
        "foo^1",
        "foo:bar",
        "foo?bar",
        "foo*bar",
        "foo[bar",
        "foo\\bar",
        "a..b",
        "foo@{0}",
        "foo.lock",
        "/working",
        "working/",
        ".",
        "refs/heads/main",
        "foo\0bar",
        "foo\x7fbar",
        "foo\x01bar",
    ] {
        assert!(
            !validate_branch_name(branch),
            "branch {branch:?} must be rejected"
        );
    }
}

// --- Risky-path glob grammar ------------------------------------------------

#[test]
fn risky_glob_grammar_accepts_repository_relative_patterns() {
    for glob in [
        ".github/workflows/**",
        "**/migrations/**",
        "Cargo.lock",
        "package-lock.json",
        "src/**/*.rs",
        "docs/*.md",
        "file?.txt",
        "a/b/c",
        "**",
        ".github/*",
        "dir/**",
        "**/foo",
        "src/*.rs",
        "a/b?/c",
        "dir.with.dots/file",
        "README.md",
    ] {
        assert!(
            validate_risky_glob(glob),
            "glob {glob:?} should be accepted"
        );
    }
}

#[test]
fn risky_glob_grammar_rejects_traversal_and_bad_double_star() {
    for glob in [
        "",
        "/abs/path",
        "a//b",
        "a/",
        "./a",
        "a/./b",
        ".",
        "..",
        "../a",
        "a/..",
        "/",
        "a../b",
        "a\\b",
        "a\0b",
        "a\nb",
        "a\x7fb",
        "foo**",
        "**foo",
        "a**b",
        "***",
        "a/**b",
        "a/b**",
        "**.md",
        "foo/**.md",
    ] {
        assert!(!validate_risky_glob(glob), "glob {glob:?} must be rejected");
    }
}

// --- List validation --------------------------------------------------------

#[test]
fn checks_accept_unique_non_empty_entries_at_limit() {
    let valid = vec![
        check("unit", "cargo test -p acme-core"),
        check("lint", "cargo clippy"),
    ];
    assert_eq!(validate_checks(&valid), Ok(()));

    let at_limit: Vec<RepoCheck> = (0..MAX_CHECKS)
        .map(|index| check(&format!("check-{index}"), "true"))
        .collect();
    assert_eq!(validate_checks(&at_limit), Ok(()));

    let over_limit: Vec<RepoCheck> = (0..=MAX_CHECKS)
        .map(|index| check(&format!("check-{index}"), "true"))
        .collect();
    assert_eq!(
        validate_checks(&over_limit),
        Err(RepositoryValidationError::TooManyChecks)
    );
}

#[test]
fn checks_reject_empty_entries_and_duplicate_names() {
    assert_eq!(
        validate_checks(&[check("  ", "cargo test")]),
        Err(RepositoryValidationError::CheckNameEmpty)
    );
    assert_eq!(
        validate_checks(&[check("unit", "   ")]),
        Err(RepositoryValidationError::CheckCommandEmpty)
    );
    assert_eq!(
        validate_checks(&[check("unit", "cargo test"), check("unit", "cargo clippy"),]),
        Err(RepositoryValidationError::CheckNameDuplicate)
    );
    assert_eq!(
        RepositoryValidationError::CheckNameEmpty.field(),
        Some("checks")
    );
    assert_eq!(
        RepositoryValidationError::CheckCommandEmpty.field(),
        Some("checks")
    );
    assert_eq!(
        RepositoryValidationError::CheckNameDuplicate.field(),
        Some("checks")
    );
    assert_eq!(
        RepositoryValidationError::TooManyChecks.field(),
        Some("checks")
    );
}

#[test]
fn required_checks_accept_unique_non_empty_names_at_limit() {
    let names: Vec<String> = vec!["CI / build".to_string(), "lint".to_string()];
    assert_eq!(validate_required_checks(&names), Ok(()));

    let at_limit: Vec<String> = (0..MAX_REQUIRED_CHECKS)
        .map(|index| format!("required-{index}"))
        .collect();
    assert_eq!(validate_required_checks(&at_limit), Ok(()));

    let over_limit: Vec<String> = (0..=MAX_REQUIRED_CHECKS)
        .map(|index| format!("required-{index}"))
        .collect();
    assert_eq!(
        validate_required_checks(&over_limit),
        Err(RepositoryValidationError::TooManyRequiredChecks)
    );
}

#[test]
fn required_checks_reject_empty_and_duplicate_names() {
    assert_eq!(
        validate_required_checks(&[" ".to_string()]),
        Err(RepositoryValidationError::RequiredCheckEmpty)
    );
    assert_eq!(
        validate_required_checks(&["CI".to_string(), "CI".to_string()]),
        Err(RepositoryValidationError::RequiredCheckDuplicate)
    );
    assert_eq!(
        RepositoryValidationError::RequiredCheckEmpty.field(),
        Some("githubRequiredChecks")
    );
    assert_eq!(
        RepositoryValidationError::RequiredCheckDuplicate.field(),
        Some("githubRequiredChecks")
    );
    assert_eq!(
        RepositoryValidationError::TooManyRequiredChecks.field(),
        Some("githubRequiredChecks")
    );
}

#[test]
fn risky_paths_validate_glob_entries_at_limit() {
    assert_eq!(
        validate_risky_paths(&[
            ".github/workflows/**".to_string(),
            "**/migrations/**".to_string(),
        ]),
        Ok(())
    );

    let at_limit: Vec<String> = (0..MAX_RISKY_PATHS)
        .map(|index| format!("path/{index}/**"))
        .collect();
    assert_eq!(validate_risky_paths(&at_limit), Ok(()));

    let over_limit: Vec<String> = (0..=MAX_RISKY_PATHS)
        .map(|index| format!("path/{index}/**"))
        .collect();
    assert_eq!(
        validate_risky_paths(&over_limit),
        Err(RepositoryValidationError::TooManyRiskyPaths)
    );

    assert_eq!(
        validate_risky_paths(&["/absolute".to_string()]),
        Err(RepositoryValidationError::RiskyPathInvalid)
    );
    assert_eq!(
        RepositoryValidationError::RiskyPathInvalid.field(),
        Some("riskyPaths")
    );
    assert_eq!(
        RepositoryValidationError::TooManyRiskyPaths.field(),
        Some("riskyPaths")
    );
}

// --- Create validation ------------------------------------------------------

#[test]
fn create_returns_normalized_repository_values() {
    let validated =
        validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &create_input())
            .expect("valid local repository");
    assert_eq!(
        validated,
        ValidatedNewRepository {
            id: REPO_ID.to_string(),
            project_id: PROJECT_ID.to_string(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(LOCAL_PATH.to_string()),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: vec![check("unit", "cargo test -p acme-core")],
            github_required_checks: vec![],
            risky_paths: vec![".github/workflows/**".to_string()],
        }
    );
}

#[test]
fn create_defaults_integration_branch_and_empty_lists() {
    let mut input = create_input();
    input.integration_branch = None;
    input.checks = None;
    input.github_required_checks = None;
    input.risky_paths = None;
    input.release_branch = None;
    let validated = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect("defaults apply");
    assert_eq!(validated.integration_branch, "working");
    assert_eq!(validated.release_branch, None);
    assert!(validated.checks.is_empty());
    assert!(validated.github_required_checks.is_empty());
    assert!(validated.risky_paths.is_empty());
}

#[test]
fn create_locks_personal_project_with_repository_field() {
    let error =
        validate_create_repository(ProjectKind::Personal, REPO_ID.to_string(), &create_input())
            .expect_err("personal cannot add repositories");
    assert_eq!(
        error,
        RepositoryValidationError::PersonalProjectLocked {
            field: "repository"
        }
    );
    assert_eq!(error.code(), ErrorCode::PersonalProjectLocked);
    assert_eq!(error.field(), Some("repository"));
    assert_eq!(
        error.details(),
        Some(ErrorDetails {
            field: Some("repository".to_string()),
            ..ErrorDetails::default()
        })
    );
    assert_eq!(error.message(), "personal project is locked");
}

#[test]
fn create_refuses_github_kind_while_disabled() {
    let mut input = create_input();
    input.kind = RepositoryKind::Github;
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("github kind disabled");
    assert_eq!(error, RepositoryValidationError::KindUnsupported);
    assert_eq!(error.code(), ErrorCode::InvalidCommand);
    assert_eq!(error.field(), Some("kind"));
    assert_eq!(error.message(), "repository kind is not supported");
}

#[test]
fn create_refuses_github_source_fields_for_local_kind() {
    let mut with_slug = create_input();
    with_slug.github_slug = Some("acme/acme-app".to_string());
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &with_slug)
        .expect_err("slug rejected for local");
    assert_eq!(error.field(), Some("githubSlug"));
    assert_eq!(error.code(), ErrorCode::InvalidCommand);

    let mut with_url = create_input();
    with_url.github_remote_url = Some("https://github.com/acme/acme-app.git".to_string());
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &with_url)
        .expect_err("remote URL rejected for local");
    assert_eq!(error.field(), Some("githubRemoteUrl"));
    assert_eq!(error.code(), ErrorCode::InvalidCommand);
}

#[test]
fn create_requires_present_absolute_local_path() {
    for path in [None, Some("".to_string()), Some("   ".to_string())] {
        let mut input = create_input();
        input.local_path = path;
        assert_eq!(
            validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input),
            Err(RepositoryValidationError::LocalPathRequired)
        );
    }
    for path in ["relative/path", "./repo", "../repo"] {
        let mut input = create_input();
        input.local_path = Some(path.to_string());
        let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
            .expect_err("relative path rejected");
        assert_eq!(error, RepositoryValidationError::LocalPathNotAbsolute);
        assert_eq!(error.field(), Some("localPath"));
        assert!(!error.message().contains(path), "message echoed path");
    }
    assert_eq!(
        RepositoryValidationError::LocalPathNotFound.field(),
        Some("localPath")
    );
    assert_eq!(
        RepositoryValidationError::LocalPathNotGitRepository.field(),
        Some("localPath")
    );
}

#[test]
fn create_requires_non_empty_name_and_keeps_supplied_text() {
    for name in ["", "   ", "\t\n"] {
        let mut input = create_input();
        input.name = name.to_string();
        assert_eq!(
            validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input),
            Err(RepositoryValidationError::NameEmpty)
        );
    }
    let mut input = create_input();
    input.name = "  Acme App  ".to_string();
    let validated = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect("non-empty name");
    assert_eq!(validated.name, "  Acme App  ");
}

#[test]
fn create_validates_branches_and_requires_distinct_pair() {
    let mut input = create_input();
    input.integration_branch = Some("-bad".to_string());
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("bad integration branch");
    assert_eq!(error, RepositoryValidationError::IntegrationBranchInvalid);
    assert_eq!(error.field(), Some("integrationBranch"));

    let mut input = create_input();
    input.release_branch = Some("bad branch".to_string());
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("bad release branch");
    assert_eq!(error, RepositoryValidationError::ReleaseBranchInvalid);
    assert_eq!(error.field(), Some("releaseBranch"));

    let mut input = create_input();
    input.integration_branch = None;
    input.release_branch = Some("working".to_string());
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("default integration collides with release");
    assert_eq!(error, RepositoryValidationError::BranchesMustDiffer);
    assert_eq!(error.field(), Some("releaseBranch"));

    let mut input = create_input();
    input.integration_branch = Some("main".to_string());
    input.release_branch = Some("release".to_string());
    let validated = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect("distinct branches");
    assert_eq!(validated.integration_branch, "main");
    assert_eq!(validated.release_branch.as_deref(), Some("release"));
}

#[test]
fn create_validates_provided_policy_lists() {
    let mut input = create_input();
    input.checks = Some(vec![check("unit", "cargo test"), check("unit", "true")]);
    assert_eq!(
        validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input),
        Err(RepositoryValidationError::CheckNameDuplicate)
    );

    let mut input = create_input();
    input.github_required_checks = Some(vec!["CI".to_string(), "CI".to_string()]);
    assert_eq!(
        validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input),
        Err(RepositoryValidationError::RequiredCheckDuplicate)
    );

    let mut input = create_input();
    input.risky_paths = Some(vec!["/absolute".to_string()]);
    assert_eq!(
        validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input),
        Err(RepositoryValidationError::RiskyPathInvalid)
    );
}

// --- Update validation ------------------------------------------------------

#[test]
fn update_replaces_mutable_settings() {
    let validated = validate_update_repository(
        ProjectKind::Standard,
        &current_repository(),
        &update_input(),
    )
    .expect("valid update");
    assert_eq!(
        validated,
        ValidatedRepositoryUpdate {
            repo_id: REPO_ID.to_string(),
            name: "acme-app-renamed".to_string(),
            integration_branch: "main".to_string(),
            release_branch: Some("release".to_string()),
            checks: vec![check("unit", "cargo test -p acme-core")],
            github_required_checks: vec!["CI / build".to_string()],
            risky_paths: vec![
                ".github/workflows/**".to_string(),
                "**/migrations/**".to_string(),
            ],
        }
    );
}

#[test]
fn update_allows_clearing_release_branch() {
    let mut input = update_input();
    input.release_branch = None;
    let validated =
        validate_update_repository(ProjectKind::Standard, &current_repository(), &input)
            .expect("release clears");
    assert_eq!(validated.release_branch, None);
}

#[test]
fn update_locks_personal_project() {
    let error = validate_update_repository(
        ProjectKind::Personal,
        &current_repository(),
        &update_input(),
    )
    .expect_err("personal locked");
    assert_eq!(
        error,
        RepositoryValidationError::PersonalProjectLocked {
            field: "repository"
        }
    );
    assert_eq!(error.code(), ErrorCode::PersonalProjectLocked);
    assert_eq!(
        error.details().and_then(|d| d.field),
        Some("repository".to_string())
    );
}

#[test]
fn update_refuses_github_kind_current_repository() {
    let mut current = current_repository();
    current.kind = RepositoryKind::Github;
    let error = validate_update_repository(ProjectKind::Standard, &current, &update_input())
        .expect_err("github kind disabled");
    assert_eq!(error, RepositoryValidationError::KindUnsupported);
}

#[test]
fn update_validates_full_replacement_fields() {
    let current = current_repository();

    let mut input = update_input();
    input.name = "  ".to_string();
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::NameEmpty)
    );

    let mut input = update_input();
    input.integration_branch = "-bad".to_string();
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::IntegrationBranchInvalid)
    );

    let mut input = update_input();
    input.release_branch = Some("bad branch".to_string());
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::ReleaseBranchInvalid)
    );

    let mut input = update_input();
    input.release_branch = Some("main".to_string());
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::BranchesMustDiffer)
    );

    let mut input = update_input();
    input.checks = vec![check("unit", " ")];
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::CheckCommandEmpty)
    );

    let mut input = update_input();
    input.github_required_checks = vec![" ".to_string()];
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::RequiredCheckEmpty)
    );

    let mut input = update_input();
    input.risky_paths = vec!["../outside".to_string()];
    assert_eq!(
        validate_update_repository(ProjectKind::Standard, &current, &input),
        Err(RepositoryValidationError::RiskyPathInvalid)
    );
}

// --- Remove and default commands -------------------------------------------

#[test]
fn remove_locks_personal_but_accepts_standard() {
    let error =
        validate_remove_repository(ProjectKind::Personal, REPO_ID).expect_err("personal locked");
    assert_eq!(
        error,
        RepositoryValidationError::PersonalProjectLocked {
            field: "repository"
        }
    );
    assert_eq!(
        validate_remove_repository(ProjectKind::Standard, REPO_ID),
        Ok(())
    );
}

#[test]
fn set_default_locks_personal_with_default_repo_field() {
    for repo_id in [Some(REPO_ID.to_string()), None] {
        let error = validate_set_project_default_repo(ProjectKind::Personal, repo_id)
            .expect_err("personal locked");
        assert_eq!(
            error,
            RepositoryValidationError::PersonalProjectLocked {
                field: "defaultRepoId"
            }
        );
        assert_eq!(error.code(), ErrorCode::PersonalProjectLocked);
        assert_eq!(
            error.details(),
            Some(ErrorDetails {
                field: Some("defaultRepoId".to_string()),
                ..ErrorDetails::default()
            })
        );
    }
    assert_eq!(
        validate_set_project_default_repo(ProjectKind::Standard, Some(REPO_ID.to_string())),
        Ok(())
    );
    assert_eq!(
        validate_set_project_default_repo(ProjectKind::Standard, None),
        Ok(())
    );
}

// --- Error surface ----------------------------------------------------------

#[test]
fn missing_branch_error_carries_safe_details_and_wire_code() {
    let error = RepositoryValidationError::MissingBranch {
        repo_id: REPO_ID.to_string(),
        branch: "release".to_string(),
    };
    assert_eq!(error.code(), ErrorCode::MissingBranch);
    assert_eq!(error.field(), None);
    assert_eq!(
        error.details(),
        Some(ErrorDetails {
            repo_id: Some(REPO_ID.to_string()),
            branch: Some("release".to_string()),
            ..ErrorDetails::default()
        })
    );
    assert_eq!(error.message(), "branch does not exist");
    assert_eq!(
        serde_json::to_value(error.code()).expect("code encodes"),
        serde_json::json!("missing_branch")
    );
}

#[test]
fn repository_is_default_conflict_carries_repo_and_field_details() {
    let error = RepositoryValidationError::RepositoryIsDefault {
        repo_id: REPO_ID.to_string(),
    };
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.field(), Some("defaultRepoId"));
    assert_eq!(
        error.details(),
        Some(ErrorDetails {
            repo_id: Some(REPO_ID.to_string()),
            field: Some("defaultRepoId".to_string()),
            ..ErrorDetails::default()
        })
    );
    assert_eq!(error.message(), "repository is the project default");
    assert_eq!(
        serde_json::to_value(error.code()).expect("code encodes"),
        serde_json::json!("conflict")
    );
}

#[test]
fn refusals_map_to_stable_contract_codes_and_fields() {
    let cases: Vec<(RepositoryValidationError, ErrorCode, Option<&'static str>)> = vec![
        (
            RepositoryValidationError::PersonalProjectLocked {
                field: "repository",
            },
            ErrorCode::PersonalProjectLocked,
            Some("repository"),
        ),
        (
            RepositoryValidationError::NameEmpty,
            ErrorCode::InvalidCommand,
            Some("name"),
        ),
        (
            RepositoryValidationError::KindUnsupported,
            ErrorCode::InvalidCommand,
            Some("kind"),
        ),
        (
            RepositoryValidationError::LocalPathRequired,
            ErrorCode::InvalidCommand,
            Some("localPath"),
        ),
        (
            RepositoryValidationError::LocalPathNotAbsolute,
            ErrorCode::InvalidCommand,
            Some("localPath"),
        ),
        (
            RepositoryValidationError::LocalPathNotFound,
            ErrorCode::InvalidCommand,
            Some("localPath"),
        ),
        (
            RepositoryValidationError::LocalPathNotGitRepository,
            ErrorCode::InvalidCommand,
            Some("localPath"),
        ),
        (
            RepositoryValidationError::IntegrationBranchInvalid,
            ErrorCode::InvalidCommand,
            Some("integrationBranch"),
        ),
        (
            RepositoryValidationError::ReleaseBranchInvalid,
            ErrorCode::InvalidCommand,
            Some("releaseBranch"),
        ),
        (
            RepositoryValidationError::BranchesMustDiffer,
            ErrorCode::InvalidCommand,
            Some("releaseBranch"),
        ),
        (
            RepositoryValidationError::MissingBranch {
                repo_id: REPO_ID.to_string(),
                branch: "release".to_string(),
            },
            ErrorCode::MissingBranch,
            None,
        ),
        (
            RepositoryValidationError::CheckNameEmpty,
            ErrorCode::InvalidCommand,
            Some("checks"),
        ),
        (
            RepositoryValidationError::CheckCommandEmpty,
            ErrorCode::InvalidCommand,
            Some("checks"),
        ),
        (
            RepositoryValidationError::CheckNameDuplicate,
            ErrorCode::InvalidCommand,
            Some("checks"),
        ),
        (
            RepositoryValidationError::TooManyChecks,
            ErrorCode::InvalidCommand,
            Some("checks"),
        ),
        (
            RepositoryValidationError::RequiredCheckEmpty,
            ErrorCode::InvalidCommand,
            Some("githubRequiredChecks"),
        ),
        (
            RepositoryValidationError::RequiredCheckDuplicate,
            ErrorCode::InvalidCommand,
            Some("githubRequiredChecks"),
        ),
        (
            RepositoryValidationError::TooManyRequiredChecks,
            ErrorCode::InvalidCommand,
            Some("githubRequiredChecks"),
        ),
        (
            RepositoryValidationError::RiskyPathInvalid,
            ErrorCode::InvalidCommand,
            Some("riskyPaths"),
        ),
        (
            RepositoryValidationError::TooManyRiskyPaths,
            ErrorCode::InvalidCommand,
            Some("riskyPaths"),
        ),
        (
            RepositoryValidationError::DefaultRepoNotInProject,
            ErrorCode::InvalidCommand,
            Some("defaultRepoId"),
        ),
        (
            RepositoryValidationError::RepositoryIsDefault {
                repo_id: REPO_ID.to_string(),
            },
            ErrorCode::Conflict,
            Some("defaultRepoId"),
        ),
        (
            RepositoryValidationError::GitHubSlugUnexpected,
            ErrorCode::InvalidCommand,
            Some("githubSlug"),
        ),
        (
            RepositoryValidationError::GitHubRemoteUrlUnexpected,
            ErrorCode::InvalidCommand,
            Some("githubRemoteUrl"),
        ),
    ];
    for (error, code, field) in cases {
        assert_eq!(error.code(), code, "{error}");
        assert_eq!(error.field(), field, "{error}");
        if let Some(field) = field {
            assert_eq!(
                error.details().and_then(|details| details.field),
                Some(field.to_string()),
                "{error}"
            );
        }
    }
}

#[test]
fn messages_are_static_and_never_echo_input() {
    let injected = "zz-injection-probe";

    let mut input = create_input();
    input.local_path = Some(format!("{injected}/relative"));
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("relative path");
    assert_eq!(error.message(), "local path must be absolute");
    assert!(!error.message().contains(injected));

    let mut input = create_input();
    input.integration_branch = Some(format!("-{injected}"));
    let error = validate_create_repository(ProjectKind::Standard, REPO_ID.to_string(), &input)
        .expect_err("bad branch");
    assert_eq!(
        error.message(),
        "integration branch is not a valid branch name"
    );
    assert!(!error.message().contains(injected));

    let error = validate_risky_paths(&[format!("/{injected}")]).expect_err("bad glob");
    assert_eq!(error.message(), "risky path must be a relative glob");
    assert!(!error.message().contains(injected));

    assert_eq!(
        RepositoryValidationError::LocalPathNotFound.message(),
        "local path does not exist"
    );
    assert_eq!(
        RepositoryValidationError::LocalPathNotGitRepository.message(),
        "local path is not a git repository"
    );
    assert_eq!(
        RepositoryValidationError::DefaultRepoNotInProject.message(),
        "default repository must belong to the project"
    );
}

#[test]
fn display_matches_message_and_error_trait_impls() {
    let error = RepositoryValidationError::KindUnsupported;
    assert_eq!(error.to_string(), error.message());
    fn assert_error<E: Error>(_: &E) {}
    assert_error(&error);
}
