//! Documentation ownership and drift checks for `cargo xtask check-docs`.
//!
//! Living documentation pages under `docs/` (excluding `docs/adr/`,
//! `docs/research/`, and the `docs/README.md` index itself) must be listed in
//! `docs/README.md`. Every relative Markdown link under `docs/` must resolve,
//! and backticked repository-rooted paths in living pages, `AGENTS.md`, and
//! `README.md` (when present) must exist. `CODING_STANDARDS.md` is excluded
//! from the repository-rooted path check.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Run the documentation checks rooted at `repo_root`.
///
/// Returns deterministic violation lines sorted lexicographically. An empty
/// vector means the documentation tree is clean.
pub fn check_docs(repo_root: &Path) -> io::Result<Vec<String>> {
    let living = discover_living_pages(repo_root)?;
    let mut violations = BTreeSet::new();

    let index_path = repo_root.join("docs/README.md");
    let listed = index_entries(&index_path)?;

    for page in &living {
        if !listed.contains(page) {
            violations.insert(format!("unlisted living doc: docs/{}", display_rel(page)));
        }
    }
    for page in &listed {
        if !living.contains(page) {
            violations.insert(format!("listed doc missing: docs/{}", display_rel(page)));
        }
    }

    check_relative_links(repo_root, &mut violations)?;
    check_repo_rooted_paths(repo_root, &living, &mut violations)?;

    Ok(violations.into_iter().collect())
}

fn check_repo_rooted_paths(
    repo_root: &Path,
    living: &BTreeSet<PathBuf>,
    violations: &mut BTreeSet<String>,
) -> io::Result<()> {
    let mut files: Vec<PathBuf> = living
        .iter()
        .map(|page| PathBuf::from("docs").join(page))
        .collect();
    for root_file in ["AGENTS.md", "README.md"] {
        if repo_root.join(root_file).is_file() {
            files.push(PathBuf::from(root_file));
        }
    }
    files.sort();
    for relative in files {
        let contents = fs::read_to_string(repo_root.join(&relative))?;
        for token in backtick_tokens(&contents) {
            if is_repo_rooted_missing(repo_root, &token) {
                violations.insert(format!(
                    "missing repo-rooted path: {} -> {}",
                    display_rel(&relative),
                    token.trim()
                ));
            }
        }
    }
    Ok(())
}

/// A parsed inline code span: the byte range of its content and the index just
/// past its closing backtick run.
struct InlineCodeSpan {
    content_start: usize,
    content_end: usize,
    end: usize,
}

/// Parse an inline code span whose opening backtick run starts at `start`.
///
/// Returns `None` when `start` is not a backtick or the span is unclosed.
fn parse_inline_code_span(line: &str, start: usize) -> Option<InlineCodeSpan> {
    let bytes = line.as_bytes();
    if bytes.get(start) != Some(&b'`') {
        return None;
    }
    let mut content_start = start;
    while content_start < bytes.len() && bytes[content_start] == b'`' {
        content_start += 1;
    }
    let ticks = content_start - start;
    let (content_end, end) = find_backtick_run(bytes, content_start, ticks)?;
    Some(InlineCodeSpan {
        content_start,
        content_end,
        end,
    })
}

/// Find the next run of exactly `ticks` backticks at or after `from`. Returns
/// the run's start and the index just past it.
fn find_backtick_run(bytes: &[u8], from: usize, ticks: usize) -> Option<(usize, usize)> {
    let mut cursor = from;
    while cursor < bytes.len() {
        if bytes[cursor] != b'`' {
            cursor += 1;
            continue;
        }
        let run_start = cursor;
        while cursor < bytes.len() && bytes[cursor] == b'`' {
            cursor += 1;
        }
        if cursor - run_start == ticks {
            return Some((run_start, cursor));
        }
    }
    None
}

fn backtick_tokens(contents: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for line in inline_lines(contents) {
        let bytes = line.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] != b'`' {
                index += 1;
                continue;
            }
            let Some(span) = parse_inline_code_span(line, index) else {
                break;
            };
            tokens.push(line[span.content_start..span.content_end].to_string());
            index = span.end;
        }
    }
    tokens
}

/// Runtime-generated directories are absent on clean checkouts: installed
/// dependencies (`node_modules`), the `dist` build output directory, and hidden
/// tool build caches (`.build`, `.git`, and similar dot-directories).
fn is_runtime_or_build_path(token: &str) -> bool {
    token.split('/').any(|component| {
        component == "node_modules"
            || component == "dist"
            || (component.starts_with('.') && component.len() > 1)
    })
}

/// Directories of the application's runtime home layout (Tessik's home tree)
/// are created on demand and never tracked in the repository.
fn is_runtime_data_path(token: &str) -> bool {
    let first = token.split('/').next().unwrap_or(token);
    matches!(first, "artifacts" | "keys" | "logs" | "omp" | "sessions")
}

/// Remote-tracking git refs such as `origin/main` are VCS references, not
/// repository paths.
fn is_git_ref(token: &str) -> bool {
    matches!(token.split('/').next(), Some("origin") | Some("upstream"))
}

/// MIME media types such as `application/json` are protocol tokens, not
/// repository paths.
fn is_media_type(token: &str) -> bool {
    let Some((type_, subtype)) = token.split_once('/') else {
        return false;
    };
    matches!(
        type_,
        "application"
            | "audio"
            | "font"
            | "image"
            | "message"
            | "model"
            | "multipart"
            | "text"
            | "video"
    ) && !subtype.is_empty()
        && subtype
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '+' | '-' | '_'))
}

fn is_repo_rooted_missing(repo_root: &Path, token: &str) -> bool {
    let token = token.trim();
    if token.is_empty()
        || token.contains(char::is_whitespace)
        || !token.contains('/')
        || token.starts_with('/')
        || token.starts_with('~')
        || token.contains('$')
        || token.contains('%')
        || token.contains("://")
        || token.contains("mailto:")
        || token.contains("...")
        || token.contains(['*', '?', '<', '>', '{', '}'])
        || is_runtime_or_build_path(token)
        || is_runtime_data_path(token)
        || is_git_ref(token)
        || is_media_type(token)
    {
        return false;
    }
    let Some((first, _)) = token.split_once('/') else {
        return false;
    };
    if first.is_empty() || first == "." || first == ".." {
        return false;
    }
    !repo_root.join(token).exists()
}

fn discover_living_pages(repo_root: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let mut pages = BTreeSet::new();
    let docs_root = repo_root.join("docs");
    if !docs_root.is_dir() {
        return Ok(pages);
    }
    let mut files = Vec::new();
    collect_markdown_files(&docs_root, &mut files)?;
    for path in files {
        let Ok(docs_relative) = path.strip_prefix(&docs_root) else {
            continue;
        };
        if docs_relative.starts_with("adr")
            || docs_relative.starts_with("research")
            || docs_relative == Path::new("README.md")
        {
            continue;
        }
        pages.insert(docs_relative.to_path_buf());
    }
    Ok(pages)
}

fn index_entries(index_path: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let contents = match fs::read_to_string(index_path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    let mut entries = BTreeSet::new();
    for link in relative_links(&contents, Path::new("docs")) {
        if !link.target.ends_with(".md") {
            continue;
        }
        let Some(resolved) = link.resolved else {
            continue;
        };
        let Ok(under_docs) = resolved.strip_prefix("docs") else {
            continue;
        };
        if under_docs.starts_with("adr") || under_docs.starts_with("research") {
            continue;
        }
        if under_docs == Path::new("README.md") {
            continue;
        }
        entries.insert(under_docs.to_path_buf());
    }
    Ok(entries)
}

fn check_relative_links(repo_root: &Path, violations: &mut BTreeSet<String>) -> io::Result<()> {
    let docs_root = repo_root.join("docs");
    if !docs_root.is_dir() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_markdown_files(&docs_root, &mut files)?;
    files.sort();
    for path in files {
        let contents = fs::read_to_string(&path)?;
        let relative = path.strip_prefix(repo_root).unwrap_or(&path).to_path_buf();
        let base = relative.parent().unwrap_or_else(|| Path::new(""));
        for link in relative_links(&contents, base) {
            let exists = link
                .resolved
                .as_deref()
                .map(|resolved| repo_root.join(resolved).exists())
                .unwrap_or(false);
            if !exists {
                violations.insert(format!(
                    "broken relative link: {} -> {}",
                    display_rel(&relative),
                    link.raw.trim()
                ));
            }
        }
    }
    Ok(())
}

fn collect_markdown_files(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_markdown_files(&path, files)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            files.push(path);
        }
    }
    Ok(())
}

/// Return lines outside fenced code blocks.
fn inline_lines(contents: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut fence: Option<&str> = None;
    for line in contents.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some("```");
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some("~~~");
            continue;
        }
        lines.push(line);
    }
    lines
}

/// Extract raw inline Markdown link destinations, skipping fenced code blocks,
/// inline code spans, and images.
fn markdown_link_targets(contents: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in inline_lines(contents) {
        scan_links_in_line(line, &mut targets);
    }
    targets
}

/// A relative Markdown link destination extracted from a page.
struct RelativeLink {
    raw: String,
    target: String,
    /// The normalized repository path, or `None` when the destination escapes
    /// the repository root.
    resolved: Option<PathBuf>,
}

/// Extract Markdown link destinations from `contents`, clean them, skip empty,
/// external, and absolute targets, and normalize the remainder against `base`.
fn relative_links(contents: &str, base: &Path) -> Vec<RelativeLink> {
    let mut links = Vec::new();
    for raw in markdown_link_targets(contents) {
        let target = clean_link_target(&raw);
        if target.is_empty() || is_external(&target) || target.starts_with('/') {
            continue;
        }
        let resolved = normalize_relative(base, &target);
        links.push(RelativeLink {
            raw,
            target,
            resolved,
        });
    }
    links
}

fn scan_links_in_line(line: &str, targets: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'`' => {
                index = parse_inline_code_span(line, index)
                    .map(|span| span.end)
                    .unwrap_or(bytes.len());
            }
            b'!' if bytes.get(index + 1) == Some(&b'[') => {
                index = skip_bracketed_link(bytes, index + 1).unwrap_or(index + 1);
            }
            b'[' => {
                if let Some((target, next)) = parse_inline_link(line, index) {
                    targets.push(target);
                    index = next;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
}

fn skip_bracketed_link(bytes: &[u8], bracket: usize) -> Option<usize> {
    let close = find_closing(bytes, bracket, b'[', b']')?;
    if bytes.get(close + 1) != Some(&b'(') {
        return Some(close + 1);
    }
    let end = find_closing(bytes, close + 1, b'(', b')')?;
    Some(end + 1)
}

fn parse_inline_link(line: &str, bracket: usize) -> Option<(String, usize)> {
    let bytes = line.as_bytes();
    let close = find_closing(bytes, bracket, b'[', b']')?;
    if bytes.get(close + 1) != Some(&b'(') {
        return None;
    }
    let end = find_closing(bytes, close + 1, b'(', b')')?;
    let raw = line.get(close + 2..end)?.to_string();
    Some((raw, end + 1))
}

fn find_closing(bytes: &[u8], open: usize, open_ch: u8, close_ch: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\\' {
            index += 2;
            continue;
        }
        if byte == open_ch {
            depth += 1;
        } else if byte == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

/// Strip an optional link title, angle brackets, and any fragment from a raw
/// Markdown destination.
fn clean_link_target(raw: &str) -> String {
    let trimmed = raw.trim();
    let destination = if let Some(rest) = trimmed.strip_prefix('<') {
        match rest.find('>') {
            Some(end) => &rest[..end],
            None => trimmed,
        }
    } else {
        trimmed
            .split_once(char::is_whitespace)
            .map(|(target, _)| target)
            .unwrap_or(trimmed)
    };
    destination
        .split_once('#')
        .map(|(target, _)| target)
        .unwrap_or(destination)
        .to_string()
}

fn is_external(target: &str) -> bool {
    let Some(colon) = target.find(':') else {
        return false;
    };
    let prefix = &target[..colon];
    if prefix.is_empty() {
        return false;
    }
    if target[..colon].contains(['/', '?']) {
        return false;
    }
    let mut chars = prefix.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn normalize_relative(base: &Path, target: &str) -> Option<PathBuf> {
    let joined = base.join(target);
    let mut stack: Vec<String> = Vec::new();
    for component in joined.components() {
        match component {
            Component::Normal(part) => stack.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(stack.into_iter().collect())
}

fn display_rel(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}
