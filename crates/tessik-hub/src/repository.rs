//! Hub-owned local git inspection seam for Repository validation.

use std::fs;
use std::path::Path;
use std::process::Command;

use tessik_contract::{CreateRepository, EntityId, ProjectKind, Repository, UpdateRepository};
use tessik_core::{
    RepositoryValidationError, ValidatedNewRepository, ValidatedRepositoryUpdate,
    validate_create_repository, validate_update_repository,
};

/// Local git inspection seam for Repository source and branch validation.
///
/// Git commands run directly (never through a shell) and never echo
/// filesystem paths or branch names in error messages. Tests exercise this
/// seam against real temporary git repositories.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalGit;

impl LocalGit {
    /// Run pure core validation and local git checks for `create_repository`.
    pub fn validate_create(
        &self,
        project_kind: ProjectKind,
        id: EntityId,
        input: &CreateRepository,
    ) -> Result<ValidatedNewRepository, RepositoryValidationError> {
        let validated = validate_create_repository(project_kind, id, input)?;
        let path = validated
            .local_path
            .as_deref()
            .ok_or(RepositoryValidationError::LocalPathRequired)?;
        self.validate_local_source(path)?;
        let repo_path = Path::new(path);
        if !self.branch_exists(repo_path, &validated.integration_branch) {
            return Err(RepositoryValidationError::MissingBranch {
                repo_id: validated.id.clone(),
                branch: validated.integration_branch.clone(),
            });
        }
        if let Some(release_branch) = validated.release_branch.as_deref()
            && !self.branch_exists(repo_path, release_branch)
        {
            return Err(RepositoryValidationError::MissingBranch {
                repo_id: validated.id.clone(),
                branch: release_branch.to_string(),
            });
        }
        Ok(validated)
    }

    /// Run pure core validation and local git checks for `update_repository`.
    pub fn validate_update(
        &self,
        project_kind: ProjectKind,
        current: &Repository,
        input: &UpdateRepository,
    ) -> Result<ValidatedRepositoryUpdate, RepositoryValidationError> {
        let validated = validate_update_repository(project_kind, current, input)?;
        let path = current
            .local_path
            .as_deref()
            .ok_or(RepositoryValidationError::LocalPathRequired)?;
        self.validate_local_source(path)?;
        let repo_path = Path::new(path);
        if !self.branch_exists(repo_path, &validated.integration_branch) {
            return Err(RepositoryValidationError::MissingBranch {
                repo_id: current.id.clone(),
                branch: validated.integration_branch.clone(),
            });
        }
        if let Some(release_branch) = validated.release_branch.as_deref()
            && !self.branch_exists(repo_path, release_branch)
        {
            return Err(RepositoryValidationError::MissingBranch {
                repo_id: current.id.clone(),
                branch: release_branch.to_string(),
            });
        }
        Ok(validated)
    }

    /// Validate that `path` is an absolute existing directory that is the root
    /// of a non-bare git worktree.
    pub fn validate_local_source(&self, path: &str) -> Result<(), RepositoryValidationError> {
        let source = Path::new(path);
        if !source.is_absolute() {
            return Err(RepositoryValidationError::LocalPathNotAbsolute);
        }
        match fs::metadata(source) {
            Ok(meta) if meta.is_dir() => {}
            _ => return Err(RepositoryValidationError::LocalPathNotGitRepository),
        }
        let inside_work_tree = git_stdout(source, &["rev-parse", "--is-inside-work-tree"])
            .is_some_and(|output| output == "true");
        if !inside_work_tree {
            return Err(RepositoryValidationError::LocalPathNotGitRepository);
        }
        let toplevel = git_stdout(source, &["rev-parse", "--show-toplevel"])
            .ok_or(RepositoryValidationError::LocalPathNotGitRepository)?;
        let canonical_source = fs::canonicalize(source)
            .map_err(|_| RepositoryValidationError::LocalPathNotGitRepository)?;
        let canonical_toplevel = fs::canonicalize(&toplevel)
            .map_err(|_| RepositoryValidationError::LocalPathNotGitRepository)?;
        if canonical_source != canonical_toplevel {
            return Err(RepositoryValidationError::LocalPathNotGitRepository);
        }
        Ok(())
    }

    /// Return whether `branch` exists as a local head ref in the repo at `path`.
    pub fn branch_exists(&self, path: &Path, branch: &str) -> bool {
        Command::new("git")
            .arg("-C")
            .arg(path)
            .arg("show-ref")
            .arg("--verify")
            .arg("--quiet")
            .arg(format!("refs/heads/{branch}"))
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn git_stdout(path: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_string())
}

/// Delete the Hub-managed directory `<home>/repos/<repo_id>` if present.
///
/// Removal never follows symlinks and never touches the stored local source
/// path or any other user directory. A missing managed directory is a no-op,
/// and an unsafe repository identifier or non-directory `repos` root is
/// refused without mutating anything.
pub fn remove_managed_repository(home: &Path, repo_id: &str) -> std::io::Result<()> {
    let mut components = Path::new(repo_id).components();
    let Some(std::path::Component::Normal(name)) = components.next() else {
        return Ok(());
    };
    if components.next().is_some() || name != std::ffi::OsStr::new(repo_id) {
        return Ok(());
    }
    let repos_root = home.join("repos");
    match fs::symlink_metadata(&repos_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Ok(());
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    }
    remove_path_no_follow(&repos_root.join(name))
}

fn remove_path_no_follow(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
        Ok(meta) => {
            if meta.file_type().is_dir() {
                for entry in fs::read_dir(path)? {
                    let entry = entry?;
                    remove_path_no_follow(&entry.path())?;
                }
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};
    use tessik_contract::{RepoCheck, RepositoryKind};

    fn run_git(path: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Tessik Test")
            .env("GIT_AUTHOR_EMAIL", "tessik-test@example.com")
            .env("GIT_COMMITTER_NAME", "Tessik Test")
            .env("GIT_COMMITTER_EMAIL", "tessik-test@example.com")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    fn init_repo(path: &Path, branch: &str) {
        fs::create_dir_all(path).unwrap();
        run_git(path, &["init", "-b", branch]);
        run_git(path, &["commit", "--allow-empty", "-m", "init"]);
    }

    fn create_input(project_id: &str, path: &str) -> CreateRepository {
        CreateRepository {
            project_id: project_id.to_string(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(path.to_string()),
            integration_branch: None,
            release_branch: None,
            checks: None,
            github_required_checks: None,
            risky_paths: None,
        }
    }

    fn current_repository(id: &str, project_id: &str, path: &str) -> Repository {
        Repository {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: "acme-app".to_string(),
            kind: RepositoryKind::Local,
            github_slug: None,
            github_remote_url: None,
            local_path: Some(path.to_string()),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: vec![RepoCheck {
                name: "unit".to_string(),
                command: "cargo test".to_string(),
            }],
            github_required_checks: vec![],
            risky_paths: vec![],
        }
    }

    fn repo_id(n: u128) -> EntityId {
        format!("0190d8f0-0000-7000-8000-{n:012x}")
    }

    #[test]
    fn validate_create_accepts_worktree_root_and_local_branches() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo, "working");
        run_git(&repo, &["branch", "release"]);

        let id = repo_id(1);
        let mut input = create_input("project-1", repo.to_str().unwrap());
        input.release_branch = Some("release".to_string());
        let validated = LocalGit
            .validate_create(ProjectKind::Standard, id.clone(), &input)
            .expect("valid local repo");
        assert_eq!(validated.id, id);
        assert_eq!(validated.integration_branch, "working");
        assert_eq!(validated.release_branch.as_deref(), Some("release"));
        assert_eq!(validated.kind, RepositoryKind::Local);

        assert!(LocalGit.branch_exists(&repo, "working"));
        assert!(LocalGit.branch_exists(&repo, "release"));
        assert!(!LocalGit.branch_exists(&repo, "missing"));
    }

    #[test]
    fn branch_exists_only_counts_local_branch_refs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo, "working");
        run_git(
            &repo,
            &["update-ref", "refs/remotes/origin/release", "HEAD"],
        );
        let refs_before = run_git(&repo, &["show-ref"]);

        assert!(!LocalGit.branch_exists(&repo, "release"));
        assert!(LocalGit.branch_exists(&repo, "working"));
        assert_eq!(run_git(&repo, &["show-ref"]), refs_before);
    }

    #[test]
    fn validate_local_source_rejects_non_git_missing_relative_and_subdir() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert!(matches!(
            LocalGit.validate_local_source(plain.to_str().unwrap()),
            Err(RepositoryValidationError::LocalPathNotGitRepository)
        ));

        let missing = dir.path().join("missing");
        assert!(matches!(
            LocalGit.validate_local_source(missing.to_str().unwrap()),
            Err(RepositoryValidationError::LocalPathNotGitRepository)
        ));

        let repo = dir.path().join("repo");
        init_repo(&repo, "working");
        let subdir = repo.join("nested");
        fs::create_dir_all(&subdir).unwrap();
        assert!(matches!(
            LocalGit.validate_local_source(subdir.to_str().unwrap()),
            Err(RepositoryValidationError::LocalPathNotGitRepository)
        ));

        let bare: PathBuf = dir.path().join("bare.git");
        fs::create_dir_all(&bare).unwrap();
        run_git(&bare, &["init", "--bare"]);
        assert!(matches!(
            LocalGit.validate_local_source(bare.to_str().unwrap()),
            Err(RepositoryValidationError::LocalPathNotGitRepository)
        ));

        let relative = create_input("project-1", "relative/path");
        assert!(matches!(
            LocalGit.validate_create(ProjectKind::Standard, repo_id(1), &relative),
            Err(RepositoryValidationError::LocalPathNotAbsolute)
        ));
    }

    #[test]
    fn create_reports_missing_integration_and_release_branch_with_repo_id() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo, "working");
        let id = repo_id(7);

        let mut missing_release = create_input("project-1", repo.to_str().unwrap());
        missing_release.release_branch = Some("release".to_string());
        let error = LocalGit
            .validate_create(ProjectKind::Standard, id.clone(), &missing_release)
            .unwrap_err();
        assert_eq!(
            error,
            RepositoryValidationError::MissingBranch {
                repo_id: id.clone(),
                branch: "release".to_string(),
            }
        );
        assert_eq!(error.code(), tessik_contract::ErrorCode::MissingBranch);
        let details = error.details().expect("details");
        assert_eq!(details.repo_id.as_deref(), Some(id.as_str()));
        assert_eq!(details.branch.as_deref(), Some("release"));

        let mut missing_integration = create_input("project-1", repo.to_str().unwrap());
        missing_integration.integration_branch = Some("main".to_string());
        let error = LocalGit
            .validate_create(ProjectKind::Standard, id.clone(), &missing_integration)
            .unwrap_err();
        assert_eq!(
            error,
            RepositoryValidationError::MissingBranch {
                repo_id: id,
                branch: "main".to_string(),
            }
        );
    }

    #[test]
    fn create_refuses_personal_lock_and_github_kind_before_git_work() {
        let dir = tempfile::tempdir().unwrap();
        let bogus = dir.path().join("not-a-repo");
        let mut input = create_input("project-1", bogus.to_str().unwrap());

        let error = LocalGit
            .validate_create(ProjectKind::Personal, repo_id(1), &input)
            .unwrap_err();
        assert_eq!(
            error,
            RepositoryValidationError::PersonalProjectLocked {
                field: "repository"
            }
        );
        assert_eq!(
            error.details().unwrap().field.as_deref(),
            Some("repository")
        );

        input.kind = RepositoryKind::Github;
        let error = LocalGit
            .validate_create(ProjectKind::Standard, repo_id(1), &input)
            .unwrap_err();
        assert_eq!(error, RepositoryValidationError::KindUnsupported);
        assert_eq!(error.details().unwrap().field.as_deref(), Some("kind"));
    }

    #[cfg(unix)]
    #[test]
    fn remove_managed_repository_deletes_managed_tree_without_following_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let managed = home.join("repos").join("manual-repo-id");
        let nested = managed.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(managed.join("clone.txt"), "managed").unwrap();
        fs::write(nested.join("file"), "nested").unwrap();

        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        symlink(&outside, managed.join("link-dir")).unwrap();
        symlink(outside.join("keep.txt"), managed.join("link-file")).unwrap();

        let user_source = dir.path().join("user-source");
        fs::create_dir_all(user_source.join(".git")).unwrap();
        fs::write(user_source.join("README.md"), "user repo").unwrap();

        remove_managed_repository(&home, "manual-repo-id").unwrap();

        assert!(!home.join("repos").join("manual-repo-id").exists());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );
        assert_eq!(
            fs::read_to_string(user_source.join("README.md")).unwrap(),
            "user repo"
        );
        assert!(user_source.join(".git").is_dir());
        assert!(home.join("repos").is_dir());

        // Missing managed directories and unsafe ids are no-ops.
        remove_managed_repository(&home, "manual-repo-id").unwrap();
        remove_managed_repository(&home, "../outside").unwrap();
        remove_managed_repository(&home, "").unwrap();
        assert!(outside.join("keep.txt").is_file());
    }

    #[test]
    fn update_uses_stored_repo_id_and_local_path_for_branch_checks() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo, "working");
        let current = current_repository(&repo_id(9), "project-1", repo.to_str().unwrap());

        let input = UpdateRepository {
            repo_id: current.id.clone(),
            name: "renamed".to_string(),
            integration_branch: "missing".to_string(),
            release_branch: None,
            checks: vec![],
            github_required_checks: vec![],
            risky_paths: vec![],
        };
        let error = LocalGit
            .validate_update(ProjectKind::Standard, &current, &input)
            .unwrap_err();
        assert_eq!(
            error,
            RepositoryValidationError::MissingBranch {
                repo_id: current.id.clone(),
                branch: "missing".to_string(),
            }
        );

        let same_path_other_repo_id = UpdateRepository {
            repo_id: "ignored-input-repo-id".to_string(),
            name: "renamed".to_string(),
            integration_branch: "working".to_string(),
            release_branch: None,
            checks: vec![],
            github_required_checks: vec![],
            risky_paths: vec![],
        };
        let validated = LocalGit
            .validate_update(ProjectKind::Standard, &current, &same_path_other_repo_id)
            .expect("existing branch validates");
        assert_eq!(validated.name, "renamed");
        assert_eq!(validated.integration_branch, "working");
        assert_eq!(validated.release_branch, None);

        let personal_error = LocalGit
            .validate_update(ProjectKind::Personal, &current, &same_path_other_repo_id)
            .unwrap_err();
        assert_eq!(
            personal_error,
            RepositoryValidationError::PersonalProjectLocked {
                field: "repository"
            }
        );
    }
}
