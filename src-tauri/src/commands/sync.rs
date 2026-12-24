use super::pack_target::{acquire_lock, finish_sync, pack_folder_name, pack_version, read_marker, Layout, PackLock, PackMarker, PackTarget};
use crate::config::{REPO_NAME, REPO_OWNER, SLUS_FOLDER, SPARSE_PATH};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use tauri::Window;
use super::report::Reporter;

/// GitHub tree entry from API response
#[derive(Debug, Deserialize, Clone)]
struct TreeEntry {
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
    sha: String,
}

/// GitHub tree response
#[derive(Debug, Deserialize)]
struct TreeResponse {
    #[allow(dead_code)]
    sha: String,
    tree: Vec<TreeEntry>,
    truncated: bool,
}

/// GitHub commit response (for getting latest commit)
#[derive(Debug, Deserialize)]
struct CommitResponse {
    sha: String,
    commit: CommitDetails,
}

#[derive(Debug, Deserialize)]
struct CommitDetails {
    committer: CommitAuthor,
}

#[derive(Debug, Deserialize)]
struct CommitAuthor {
    date: String,
}

/// GitHub compare response
#[derive(Debug, Deserialize)]
struct CompareResponse {
    /// `ahead`, `identical`, `behind` or `diverged`: where head stands from base.
    #[serde(default)]
    status: Option<String>,
    files: Option<Vec<CompareFile>>,
}

/// Whether the compare API's file list is the change from the installed commit to the target: only
/// when the target is that commit or newer (`identical`, `ahead`). For an older target (`behind`) or
/// one on another line (`diverged`) GitHub lists the files changed since the two commits' merge base,
/// which for an older target is empty, so an incremental sync would change nothing and still
/// rename the pack folder for the target. A
/// status GitHub does not give is treated the same way: a full sync compares every file.
pub fn incremental_applies(status: Option<&str>) -> bool {
    matches!(status, Some("ahead") | Some("identical"))
}

/// File entry in compare response
#[derive(Debug, Deserialize, Clone)]
struct CompareFile {
    filename: String,
    status: String, // "added", "modified", "removed", "renamed"
    previous_filename: Option<String>,
    #[allow(dead_code)]
    sha: Option<String>,
}

/// Progress payload for sync events
#[derive(Clone, Serialize)]
pub struct SyncProgressPayload {
    pub stage: String,
    pub message: String,
    pub current: Option<u32>,
    pub total: Option<u32>,
}

/// Sync result summary
#[derive(Debug, Clone, Serialize)]
pub struct SyncResult {
    pub files_downloaded: u32,
    pub files_deleted: u32,
    pub files_renamed: u32,
    pub files_skipped: u32,
    pub new_commit_sha: String,
    /// PenguinScreen2 target: the pack folder's name after the sync
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack_folder: Option<String>,
}

/// Verification scan result (discrepancies found)
#[derive(Debug, Clone, Serialize)]
pub struct VerificationResult {
    pub files_to_download: Vec<VerificationFile>,
    pub files_to_delete: Vec<String>,
    pub has_discrepancies: bool,
}

/// Quick count check result (fast, no SHA computation)
#[derive(Debug, Clone, Serialize)]
pub struct QuickCheckResult {
    pub local_count: usize,
    pub remote_count: usize,
    pub counts_match: bool,
}

/// File that needs to be downloaded during verification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationFile {
    pub path: String,
    pub to_disabled: bool,
}

/// Sync analysis result - what will happen if sync proceeds
#[derive(Debug, Clone, Serialize)]
pub struct SyncAnalysis {
    /// Files that don't exist locally (will be added)
    pub files_to_add: Vec<SyncFile>,
    /// Files that exist locally but have different content (will be replaced)
    pub files_to_replace: Vec<SyncFile>,
    /// Files that exist locally but not in remote (will be deleted)
    pub files_to_delete: Vec<String>,
    /// Latest commit SHA
    pub commit_sha: String,
}

/// File info for sync operations
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncFile {
    pub path: String,
    pub to_disabled: bool,
}

/// Check if content is likely a text file (no null bytes in first 8KB)
fn is_text_content(content: &[u8]) -> bool {
    let check_len = content.len().min(8192);
    !content[..check_len].contains(&0)
}

/// Normalize line endings: CRLF -> LF, standalone CR -> LF
fn normalize_line_endings(content: Vec<u8>) -> Vec<u8> {
    let mut normalized = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        if content[i] == b'\r' {
            // Check if this is CRLF or standalone CR
            if i + 1 < content.len() && content[i + 1] == b'\n' {
                // CRLF -> LF
                normalized.push(b'\n');
                i += 2;
            } else {
                // Standalone CR -> LF
                normalized.push(b'\n');
                i += 1;
            }
        } else {
            normalized.push(content[i]);
            i += 1;
        }
    }
    normalized
}

/// Compute git blob SHA for raw content
fn compute_sha_for_content(content: &[u8]) -> String {
    let header = format!("blob {}\0", content.len());
    let mut hasher = Sha1::new();
    hasher.update(header.as_bytes());
    hasher.update(content);
    hex::encode(hasher.finalize())
}

/// Compute git blob SHA for a file (same format git uses)
/// Returns both the raw SHA and normalized SHA for text files
fn compute_git_blob_sha(path: &Path) -> Result<String, String> {
    let content = fs::read(path).map_err(|e| format!("Failed to read file: {}", e))?;
    Ok(compute_sha_for_content(&content))
}

/// Compute git blob SHA, trying both raw and normalized versions for text files
/// Returns the SHA that matches the expected one, or raw SHA if no expected SHA provided
fn compute_git_blob_sha_with_normalization(path: &Path, expected_sha: Option<&str>) -> Result<String, String> {
    let content = fs::read(path).map_err(|e| format!("Failed to read file: {}", e))?;

    // Compute raw SHA first
    let raw_sha = compute_sha_for_content(&content);

    // If no expected SHA or raw matches, return raw
    if expected_sha.is_none() || expected_sha == Some(raw_sha.as_str()) {
        return Ok(raw_sha);
    }

    // For text files, try normalized version
    if is_text_content(&content) {
        let normalized = normalize_line_endings(content);
        let normalized_sha = compute_sha_for_content(&normalized);

        if expected_sha == Some(normalized_sha.as_str()) {
            return Ok(normalized_sha);
        }
    }

    // Return raw SHA if nothing matched
    Ok(raw_sha)
}

/// Check if a filename is a junk file that can be safely deleted during cleanup
fn is_junk_file(name: &str) -> bool {
    // All hidden files (starting with .)
    if name.starts_with('.') {
        return true;
    }
    // Windows junk files
    if name.eq_ignore_ascii_case("Thumbs.db") || name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("ehthumbs.db") {
        return true;
    }
    false
}

/// After a sync removed or moved a file out of a folder, remove that folder if
/// nothing is left in it but OS junk files, then its parent the same way, and so
/// on up to (but never including) the game's texture folder.
///
/// Only folders the sync itself just emptied are touched. Folders the pack does
/// not own (the emulator's `dumps`, the player's own folders) are never visited,
/// even when they are empty or hold hidden files.
fn remove_emptied_folders(slus_path: &Path, removed_file: &Path) -> u32 {
    let mut removed = 0;
    let mut dir = match removed_file.parent() {
        Some(parent) => parent.to_path_buf(),
        None => return 0,
    };

    while dir != slus_path && dir.starts_with(slus_path) {
        let entries: Vec<_> = match fs::read_dir(&dir) {
            Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
            Err(_) => break,
        };
        let only_junk = entries.iter().all(|entry| {
            entry.path().is_file() && entry.file_name().to_str().map_or(false, is_junk_file)
        });
        if !only_junk {
            break;
        }
        for entry in &entries {
            let _ = fs::remove_file(entry.path());
        }
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        removed += 1;
        dir = match dir.parent() {
            Some(parent) => parent.to_path_buf(),
            None => break,
        };
    }

    removed
}

/// Whether a sync leaves this repository path alone. `mods` is set for the PenguinScreen2 layout
/// ([`Layout::syncs_mods`]): there a path under `MODS/` is synced like the rest of the pack (the team's
/// mod files sit in folders named `user-customs`), its hidden names excepted. Every other path, and
/// every path in the PCSX2 layout, keeps [`should_skip_path`]; so the pack folder's `user-customs`, where
/// the launcher copies a turned-on mod and the player keeps their own textures, is never touched.
fn sync_skips(mods: bool, path: &str) -> bool {
    if mods && path.starts_with("MODS/") {
        return path.split('/').any(|c| c.starts_with('.'));
    }
    should_skip_path(path)
}

/// Check if a path should be skipped (user-customs folder, JSGME, MODS, or hidden files)
fn should_skip_path(path: &str) -> bool {
    // Skip user-customs folder
    if path.contains("user-customs") {
        return true;
    }
    // Skip anything related to MODS
    if path.contains("MODS") {
        return true;
    }		
    // Skip anything related to JSGME
    if path.contains("JSGME") {
        return true;
    }
    // Skip hidden files/directories (starting with .)
    for component in path.split('/') {
        if component.starts_with('.') {
            return true;
        }
    }
    false
}

/// Check if a filename is a disabled (dash-prefixed) version
fn is_disabled_filename(filename: &str) -> bool {
    filename.starts_with('-')
}

/// Get just the filename from a path
fn get_filename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Get the disabled version path for a file
fn get_disabled_path(path: &str) -> String {
    if let Some(pos) = path.rfind('/') {
        let dir = &path[..pos + 1];
        let file = &path[pos + 1..];
        format!("{}-{}", dir, file)
    } else {
        format!("-{}", path)
    }
}

/// Get the enabled version path for a disabled file
fn get_enabled_path(path: &str) -> Option<String> {
    let filename = get_filename(path);
    if !is_disabled_filename(filename) {
        return None;
    }

    if let Some(pos) = path.rfind("/-") {
        let dir = &path[..pos + 1];
        let file = &path[pos + 2..]; // Skip "/-"
        Some(format!("{}{}", dir, file))
    } else if path.starts_with('-') {
        Some(path[1..].to_string())
    } else {
        None
    }
}

/// The folder part of a relative path ("" for a file directly in the game's texture folder)
fn parent_folder(path: &str) -> &str {
    path.rfind('/').map_or("", |pos| &path[..pos])
}

/// What the texture pack owns inside the game's texture folder.
///
/// The game's texture folder also holds files the pack never put there: the
/// emulator writes its texture dumps into `dumps/`, and players add their own
/// folders of replacements. A sync may only remove a file the pack put there.
struct PackOwnership {
    /// Every folder the pack has now: each parent folder of each file it ships
    /// ("" is the game's texture folder itself).
    folders: HashSet<String>,
    /// The files the pack shipped at the version the player last synced to, when known.
    previous_files: Option<HashSet<String>>,
}

impl PackOwnership {
    fn new(remote_files: &HashMap<String, String>, previous_files: Option<HashSet<String>>) -> Self {
        let mut folders = HashSet::new();
        folders.insert(String::new());
        for path in remote_files.keys() {
            let mut folder = parent_folder(path);
            // A folder already recorded means its parents are recorded too.
            while folders.insert(folder.to_string()) {
                folder = parent_folder(folder);
            }
        }
        PackOwnership { folders, previous_files }
    }

    /// Whether the pack put this local file there: it sits in a folder the pack
    /// has, or the pack shipped it (or the file it is a disabled copy of) at the
    /// version the player last synced to.
    fn put_there(&self, local_path: &str) -> bool {
        if self.folders.contains(parent_folder(local_path)) {
            return true;
        }
        if let Some(previous) = &self.previous_files {
            if previous.contains(local_path) {
                return true;
            }
            if let Some(enabled_path) = get_enabled_path(local_path) {
                return previous.contains(&enabled_path);
            }
        }
        false
    }
}

/// Choose the local files a sync deletes: files the pack put there that the
/// repository no longer has. Files the pack never owned are never chosen.
///
/// A disabled (dash-prefixed) copy of a repository file is kept. When
/// `drop_disabled_if_enabled_present` is set, a disabled copy is deleted if the
/// enabled file is also present locally (the enabled one takes precedence).
fn select_files_to_delete(
    local_files: &HashMap<String, String>,
    remote_files: &HashMap<String, String>,
    ownership: &PackOwnership,
    drop_disabled_if_enabled_present: bool,
    mods: bool,
) -> Vec<String> {
    let mut files_to_delete: Vec<String> = Vec::new();

    for local_path in local_files.keys() {
        if sync_skips(mods, local_path) {
            continue;
        }

        // First, check if the exact local path exists in remote
        // (handles files like "-.png" that are actual repo files with dash in name)
        if remote_files.contains_key(local_path) {
            continue;
        }

        // Never delete what the pack did not put there (emulator dumps, the player's own folders)
        if !ownership.put_there(local_path) {
            continue;
        }

        // If this looks like a disabled file (dash prefix), check if enabled version exists
        if is_disabled_filename(get_filename(local_path)) {
            if let Some(enabled_path) = get_enabled_path(local_path) {
                // If enabled version exists LOCALLY, delete the disabled version
                // (having both doesn't make sense - enabled takes precedence)
                if drop_disabled_if_enabled_present && local_files.contains_key(&enabled_path) {
                    files_to_delete.push(local_path.clone());
                    continue;
                }
                // If enabled version exists in remote (but not locally), keep disabled version
                if remote_files.contains_key(&enabled_path) {
                    continue; // This is a user-disabled version of a repo file
                }
            }
        }

        // File doesn't exist in remote (neither exact path nor enabled version)
        files_to_delete.push(local_path.clone());
    }

    files_to_delete
}

/// The sentence for a GitHub API refusal that is its request limit (403 or 429 with
/// `x-ratelimit-remaining: 0`), or None for any other refusal. Without a token GitHub allows 60
/// API requests an hour from one address; `reset` is the header's Unix time when it lifts.
pub fn rate_limit_sentence(status: u16, remaining: Option<&str>, reset: Option<&str>, now_secs: u64, has_token: bool) -> Option<String> {
    if !(status == 403 || status == 429) || remaining.map(str::trim) != Some("0") {
        return None;
    }
    let wait = reset
        .and_then(|r| r.trim().parse::<u64>().ok())
        .map(|at| at.saturating_sub(now_secs))
        .map(|secs| match (secs + 59) / 60 {
            0 | 1 => "about a minute".to_string(),
            m => format!("about {} minutes", m),
        })
        .unwrap_or_else(|| "up to an hour".to_string());
    Some(if has_token {
        format!("GitHub's request limit for your token was reached. Try again in {}.", wait)
    } else {
        format!(
            "GitHub's limit of 60 requests an hour without a token was reached. Try again in {}, or add a GitHub token above, which lifts the limit.",
            wait
        )
    })
}

/// [`rate_limit_sentence`] for a response GitHub refused, read from its headers.
fn rate_limited(response: &reqwest::Response, token: &Option<String>) -> Option<String> {
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    rate_limit_sentence(response.status().as_u16(), header("x-ratelimit-remaining"), header("x-ratelimit-reset"), now, token.is_some())
}

/// Build request with optional auth token
fn build_request(client: &Client, url: &str, token: &Option<String>) -> reqwest::RequestBuilder {
    let mut req = client
        .get(url)
        .header("User-Agent", "NCAA-NEXT-Textures-Downloader")
        .header("Accept", "application/vnd.github.v3+json");

    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {}", t));
    }

    req
}

/// Get the latest commit SHA for the main branch
#[tauri::command]
pub async fn get_latest_commit() -> Result<String, String> {
    get_latest_commit_with_token(&None).await
}

async fn get_latest_commit_with_token(token: &Option<String>) -> Result<String, String> {
    get_ref_commit_with_token("main", token).await
}

/// The commit a ref (a branch or a release tag) points at
async fn get_ref_commit_with_token(git_ref: &str, token: &Option<String>) -> Result<String, String> {
    let (sha, _) = get_commit_details_with_token(git_ref, token).await?;
    Ok(sha)
}

/// The pack's release tags, newest first as GitHub lists them
#[tauri::command]
pub async fn list_pack_tags(github_token: Option<String>) -> Result<Vec<String>, String> {
    #[derive(Deserialize)]
    struct Tag {
        name: String,
    }
    let client = Client::new();
    let url = format!("https://api.github.com/repos/{}/{}/tags?per_page=100", REPO_OWNER, REPO_NAME);
    let response = build_request(&client, &url, &github_token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch the pack's releases: {}", e))?;
    if !response.status().is_success() {
        if let Some(s) = rate_limited(&response, &github_token) {
            return Err(s);
        }
        return Err(format!("GitHub API error: {}", response.status()));
    }
    let tags: Vec<Tag> = response.json().await.map_err(|e| format!("Failed to parse the release list: {}", e))?;
    Ok(tags.into_iter().map(|t| t.name).collect())
}

/// Fetch commit details (sha and date) for a given commit reference
async fn get_commit_details_with_token(commit_ref: &str, token: &Option<String>) -> Result<(String, String), String> {
    let client = Client::new();
    let url = format!(
        "https://api.github.com/repos/{}/{}/commits/{}",
        REPO_OWNER, REPO_NAME, commit_ref
    );

    let response = build_request(&client, &url, token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch commit: {}", e))?;

    if !response.status().is_success() {
        if let Some(s) = rate_limited(&response, token) {
            return Err(s);
        }
        return Err(format!(
            "GitHub API error: {} - {}",
            response.status(),
            response.text().await.unwrap_or_default()
        ));
    }

    let commit: CommitResponse = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse commit response: {}", e))?;

    Ok((commit.sha, commit.commit.committer.date))
}

/// Fetch a single tree from GitHub API
async fn fetch_tree(client: &Client, tree_sha: &str, recursive: bool, token: &Option<String>) -> Result<TreeResponse, String> {
    let url = if recursive {
        format!(
            "https://api.github.com/repos/{}/{}/git/trees/{}?recursive=1",
            REPO_OWNER, REPO_NAME, tree_sha
        )
    } else {
        format!(
            "https://api.github.com/repos/{}/{}/git/trees/{}",
            REPO_OWNER, REPO_NAME, tree_sha
        )
    };

    let response = build_request(client, &url, token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch tree: {}", e))?;

    if !response.status().is_success() {
        if let Some(s) = rate_limited(&response, token) {
            return Err(s);
        }
        return Err(format!(
            "GitHub API error: {} - {}",
            response.status(),
            response.text().await.unwrap_or_default()
        ));
    }

    response
        .json()
        .await
        .map_err(|e| format!("Failed to parse tree response: {}", e))
}

/// Navigate to a subtree by path (e.g., "textures/SLUS-21214")
async fn get_subtree_sha(client: &Client, root_sha: &str, path: &str, token: &Option<String>) -> Result<String, String> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut current_sha = root_sha.to_string();

    for part in parts {
        let tree = fetch_tree(client, &current_sha, false, token).await?;

        let entry = tree.tree.iter()
            .find(|e| e.path == part && e.entry_type == "tree")
            .ok_or_else(|| format!("Path component '{}' not found in repository", part))?;

        current_sha = entry.sha.clone();
    }

    Ok(current_sha)
}

/// Recursively fetch all files from a tree, handling truncation
async fn fetch_tree_files_recursive(
    client: &Client,
    tree_sha: &str,
    base_path: &str,
    file_map: &mut HashMap<String, String>,
    token: &Option<String>,
) -> Result<(), String> {
    let tree = fetch_tree(client, tree_sha, true, token).await?;

    if tree.truncated {
        // Tree is truncated, need to fetch each subdirectory individually
        let tree_non_recursive = fetch_tree(client, tree_sha, false, token).await?;

        for entry in tree_non_recursive.tree {
            let entry_path = if base_path.is_empty() {
                entry.path.clone()
            } else {
                format!("{}/{}", base_path, entry.path)
            };

            if entry.entry_type == "blob" {
                file_map.insert(entry_path, entry.sha);
            } else if entry.entry_type == "tree" {
                // Recursively fetch this subdirectory
                Box::pin(fetch_tree_files_recursive(client, &entry.sha, &entry_path, file_map, token)).await?;
            }
        }
    } else {
        // Tree is complete, add all files
        for entry in tree.tree {
            if entry.entry_type == "blob" {
                let entry_path = if base_path.is_empty() {
                    entry.path
                } else {
                    format!("{}/{}", base_path, entry.path)
                };
                file_map.insert(entry_path, entry.sha);
            }
        }
    }

    Ok(())
}

/// Fetch the GitHub tree for the sparse path (used for full sync)
async fn fetch_github_tree(git_ref: &str, token: &Option<String>) -> Result<(HashMap<String, String>, String), String> {
    let client = Client::new();

    // First get the commit the ref points at
    let commit_sha = get_ref_commit_with_token(git_ref, token).await?;
    let file_map = fetch_github_tree_at(&client, &commit_sha, token).await?;

    Ok((file_map, commit_sha))
}

/// Fetch the files under the sparse path at a given commit
async fn fetch_github_tree_at(client: &Client, commit_sha: &str, token: &Option<String>) -> Result<HashMap<String, String>, String> {
    // Navigate to the SPARSE_PATH subtree to avoid fetching the entire repo
    let subtree_sha = get_subtree_sha(client, commit_sha, SPARSE_PATH, token).await?;

    // Now fetch all files from this subtree
    let mut file_map: HashMap<String, String> = HashMap::new();
    fetch_tree_files_recursive(client, &subtree_sha, "", &mut file_map, token).await?;

    Ok(file_map)
}

/// Work out what the pack owns locally: the folders it has now, plus the files it
/// shipped at the version the player last synced to (fetched only when that
/// version differs from the latest one). If that version cannot be read, files in
/// folders the pack no longer has are kept rather than guessed at.
async fn pack_ownership(
    remote_files: &HashMap<String, String>,
    latest_commit: &str,
    last_sync_commit: Option<&str>,
    token: &Option<String>,
    window: &Reporter,
) -> PackOwnership {
    let previous_files = match last_sync_commit {
        Some(last) if last != latest_commit => {
            let _ = window.emit("sync-progress", SyncProgressPayload {
                stage: "fetching".to_string(),
                message: "Fetching the file list of your last synced version...".to_string(),
                current: None,
                total: None,
            });
            match fetch_github_tree_at(&Client::new(), last, token).await {
                Ok(files) => Some(files.into_keys().collect()),
                Err(e) => {
                    let _ = window.emit("sync-progress", SyncProgressPayload {
                        stage: "fetching".to_string(),
                        message: format!(
                            "Could not read your last synced version ({}); files in folders the pack no longer has will be kept",
                            e
                        ),
                        current: None,
                        total: None,
                    });
                    None
                }
            }
        }
        _ => None,
    };
    PackOwnership::new(remote_files, previous_files)
}

/// GitHub Compare API file limit
const GITHUB_COMPARE_FILE_LIMIT: usize = 300;

/// Fetch changed files between two commits using compare API
/// Returns (files, is_truncated) - truncated if exactly 300 files returned
async fn fetch_changed_files(
    base_sha: &str,
    head_sha: &str,
    token: &Option<String>,
) -> Result<(Vec<CompareFile>, bool, Option<String>), String> {
    let client = Client::new();
    let url = format!(
        "https://api.github.com/repos/{}/{}/compare/{}...{}",
        REPO_OWNER, REPO_NAME, base_sha, head_sha
    );

    let response = build_request(&client, &url, token)
        .send()
        .await
        .map_err(|e| format!("Failed to compare commits: {}", e))?;

    if !response.status().is_success() {
        if let Some(s) = rate_limited(&response, token) {
            return Err(s);
        }
        return Err(format!(
            "GitHub API error: {} - {}",
            response.status(),
            response.text().await.unwrap_or_default()
        ));
    }

    let compare: CompareResponse = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse compare response: {}", e))?;

    let files = compare.files.unwrap_or_default();
    let is_truncated = files.len() >= GITHUB_COMPARE_FILE_LIMIT;

    Ok((files, is_truncated, compare.status))
}

/// Build a map of local files (relative_path -> sha)
#[cfg(test)]
fn build_local_file_map(textures_dir: &Path) -> Result<HashMap<String, String>, String> {
    build_local_file_map_in(&Layout::Slus { slus: textures_dir.join(SLUS_FOLDER) })
}

/// Build the map of local files, keyed by their path in the repository's game folder
fn build_local_file_map_in(layout: &Layout) -> Result<HashMap<String, String>, String> {
    if !layout.slus().exists() {
        return Err(format!("{} folder not found", SLUS_FOLDER));
    }

    let mut file_map: HashMap<String, String> = HashMap::new();
    for (root, prefix, exclude) in layout.scan_roots() {
        if !root.exists() {
            continue;
        }
        let mut found: HashMap<String, String> = HashMap::new();
        let mods = layout.syncs_mods();
        let skip = |rel: &str| sync_skips(mods, &format!("{}{}", prefix, rel));
        build_local_file_map_recursive(&root, &root, &mut found, &skip)?;
        for (rel, sha) in found {
            if exclude.map_or(false, |ex| rel == ex || rel.starts_with(&format!("{}/", ex))) {
                continue;
            }
            file_map.insert(format!("{}{}", prefix, rel), sha);
        }
    }
    Ok(file_map)
}

/// The repository's files a sync manages, counted the way the local count counts them: not
/// what should_skip_path skips, and not a junk name (`Thumbs.db` and the like), which the local
/// count never counts even when the pack ships one.
fn counted_repo_files(remote_files: &HashMap<String, String>, mods: bool) -> usize {
    remote_files
        .keys()
        .filter(|p| !sync_skips(mods, p) && !p.rsplit('/').next().map_or(false, is_junk_file))
        .count()
}

/// Count local files quickly (no SHA computation). Only files in folders the pack
/// has are counted, so the emulator's dumps and the player's own folders do not
/// make the count disagree with the repository. OS junk files are not counted.
#[cfg(test)]
fn count_local_files(textures_dir: &Path, ownership: &PackOwnership) -> Result<usize, String> {
    count_local_files_in(&Layout::Slus { slus: textures_dir.join(SLUS_FOLDER) }, ownership)
}

fn count_local_files_in(layout: &Layout, ownership: &PackOwnership) -> Result<usize, String> {
    if !layout.slus().exists() {
        return Err(format!("{} folder not found", SLUS_FOLDER));
    }

    let mut count = 0;
    for (root, prefix, exclude) in layout.scan_roots() {
        if root.exists() {
            count_local_files_recursive(&root, &root, prefix, exclude, ownership, layout.syncs_mods(), &mut count)?;
        }
    }
    Ok(count)
}

fn count_local_files_recursive(
    base_path: &Path,
    current_path: &Path,
    prefix: &str,
    exclude: Option<&str>,
    ownership: &PackOwnership,
    mods: bool,
    count: &mut usize,
) -> Result<(), String> {
    let entries = fs::read_dir(current_path)
        .map_err(|e| format!("Failed to read directory: {}", e))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read entry: {}", e))?;
        let path = entry.path();

        // Skip hidden files and OS junk files
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if is_junk_file(name) {
                continue;
            }
        }

        if path.is_dir() {
            count_local_files_recursive(base_path, &path, prefix, exclude, ownership, mods, count)?;
        } else if path.is_file() {
            let relative_path = path
                .strip_prefix(base_path)
                .map_err(|e| format!("Failed to get relative path: {}", e))?
                .to_string_lossy()
                .to_string();

            let relative_path = relative_path.replace('\\', "/");
            if exclude.map_or(false, |ex| relative_path.starts_with(&format!("{}/", ex))) {
                continue;
            }
            let relative_path = format!("{}{}", prefix, relative_path);

            // Skip user-customs, and anything the pack did not put there
            if sync_skips(mods, &relative_path) || !ownership.put_there(&relative_path) {
                continue;
            }

            *count += 1;
        }
    }

    Ok(())
}

fn build_local_file_map_recursive(
    base_path: &Path,
    current_path: &Path,
    file_map: &mut HashMap<String, String>,
    skip: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    let entries = fs::read_dir(current_path)
        .map_err(|e| format!("Failed to read directory: {}", e))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read entry: {}", e))?;
        let path = entry.path();

        // Skip hidden files
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.') {
                continue;
            }
        }

        if path.is_dir() {
            build_local_file_map_recursive(base_path, &path, file_map, skip)?;
        } else if path.is_file() {
            let relative_path = path
                .strip_prefix(base_path)
                .map_err(|e| format!("Failed to get relative path: {}", e))?
                .to_string_lossy()
                .to_string();

            // Use forward slashes for consistency
            let relative_path = relative_path.replace('\\', "/");

            // Skip user-customs (the caller's rule for this root)
            if skip(&relative_path) {
                continue;
            }

            let sha = compute_git_blob_sha(&path)?;
            file_map.insert(relative_path, sha);
        }
    }

    Ok(())
}

/// Download a file from GitHub raw content
async fn download_file(
    client: &Client,
    git_ref: &str,
    relative_path: &str,
    dest_path: &Path,
    token: &Option<String>,
) -> Result<(), String> {
    let url = format!(
        "https://raw.githubusercontent.com/{}/{}/{}/{}/{}",
        REPO_OWNER, REPO_NAME, git_ref, SPARSE_PATH, relative_path
    );

    let mut req = client
        .get(&url)
        .header("User-Agent", "NCAA-NEXT-Textures-Downloader");

    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {}", t));
    }

    let response = req
        .send()
        .await
        .map_err(|e| format!("Failed to download file: {}", e))?;

    if !response.status().is_success() {
        return Err(format!(
            "Failed to download {}: HTTP {}",
            relative_path,
            response.status()
        ));
    }

    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Failed to read file content: {}", e))?;

    // Ensure parent directory exists
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory: {}", e))?;
    }

    fs::write(dest_path, &bytes).map_err(|e| format!("Failed to write file: {}", e))?;

    Ok(())
}

/// Check if a local file exists (either normal or disabled version)
/// Returns (exists, is_disabled, actual_path)
fn find_local_file(layout: &Layout, relative_path: &str) -> (bool, bool, PathBuf) {
    let normal_path = layout.local_path(relative_path);
    if normal_path.exists() {
        return (true, false, normal_path);
    }

    let disabled_path = layout.local_path(&get_disabled_path(relative_path));
    if disabled_path.exists() {
        return (true, true, disabled_path);
    }

    (false, false, normal_path)
}

/// Run incremental sync (only changes since last sync)
async fn run_incremental_sync(
    layout: &Layout,
    git_ref: &str,
    last_commit: &str,
    token: &Option<String>,
    window: &Reporter,
) -> Result<SyncResult, String> {
    let client = Client::new();

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "fetching".to_string(),
        message: "Fetching changes since last sync...".to_string(),
        current: None,
        total: None,
    });

    // Get the commit the ref points at now
    let latest_sha = get_ref_commit_with_token(git_ref, token).await?;

    if latest_sha == last_commit {
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "complete".to_string(),
            message: "Already up to date!".to_string(),
            current: None,
            total: None,
        });
        return Ok(SyncResult {
            files_downloaded: 0,
            files_deleted: 0,
            files_renamed: 0,
            files_skipped: 0,
            new_commit_sha: latest_sha,
            pack_folder: None,
        });
    }

    // Get changed files
    let (changed_files, is_truncated, status) = fetch_changed_files(last_commit, &latest_sha, token).await?;

    // The target is older than the installed commit, or on another line: the list is not the change
    // from one to the other, so every file is compared instead.
    if !incremental_applies(status.as_deref()) {
        return Err(format!(
            "NOT_NEWER: the release asked for is not newer than the installed textures ({}), falling back to full sync",
            status.as_deref().unwrap_or("no status")
        ));
    }

    // If the response is truncated (300+ files), fall back to full sync
    if is_truncated {
        return Err("TRUNCATED: Too many changed files, falling back to full sync".to_string());
    }

    // Filter to only files in our sparse path
    let prefix = format!("{}/", SPARSE_PATH);
    let relevant_files: Vec<CompareFile> = changed_files
        .into_iter()
        .filter(|f| f.filename.strip_prefix(&prefix).map_or(false, |rel| !sync_skips(layout.syncs_mods(), rel)))
        .collect();

    let total = relevant_files.len() as u32;
    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "comparing".to_string(),
        message: format!("Found {} changed files", total),
        current: None,
        total: None,
    });

    let mut downloaded: u32 = 0;
    let mut deleted: u32 = 0;
    let mut renamed: u32 = 0;
    let mut skipped: u32 = 0;

    for (i, file) in relevant_files.iter().enumerate() {
        let relative_path = file.filename.strip_prefix(&prefix).unwrap().to_string();

        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "syncing".to_string(),
            message: format!("[{}] {}", file.status, relative_path),
            current: Some(i as u32 + 1),
            total: Some(total),
        });

        match file.status.as_str() {
            "added" | "modified" => {
                // Check if we have a disabled version locally
                let (exists, is_disabled, local_path) = find_local_file(layout, &relative_path);

                if exists && is_disabled {
                    // Download to the disabled path (preserve disabled state)
                    let disabled_rel_path = get_disabled_path(&relative_path);
                    let dest = layout.local_path(&disabled_rel_path);
                    download_file(&client, git_ref, &relative_path, &dest, token).await?;
                } else {
                    // Download to normal path
                    download_file(&client, git_ref, &relative_path, &local_path, token).await?;
                }
                downloaded += 1;
            }
            "removed" => {
                // Delete the file (check both normal and disabled versions)
                let (exists, _, local_path) = find_local_file(layout, &relative_path);
                if exists {
                    fs::remove_file(&local_path)
                        .map_err(|e| format!("Failed to delete {}: {}", relative_path, e))?;
                    deleted += 1;

                    // Remove the folders this left empty
                    remove_emptied_folders(&layout.root_for(&relative_path), &local_path);
                }
            }
            "renamed" => {
                if let Some(old_filename) = &file.previous_filename {
                    if old_filename.starts_with(&prefix) {
                        let old_rel_path = old_filename.strip_prefix(&prefix).unwrap();
                        let (exists, is_disabled, old_local_path) = find_local_file(layout, old_rel_path);

                        if exists {
                            // Determine new path (preserve disabled state)
                            let new_local_path = if is_disabled {
                                layout.local_path(&get_disabled_path(&relative_path))
                            } else {
                                layout.local_path(&relative_path)
                            };

                            // Ensure parent directory exists
                            if let Some(parent) = new_local_path.parent() {
                                fs::create_dir_all(parent)
                                    .map_err(|e| format!("Failed to create directory: {}", e))?;
                            }

                            // Move the file
                            super::pack_target::move_entry(&old_local_path, &new_local_path)
                                .map_err(|e| format!("Failed to rename {}: {}", old_rel_path, e))?;
                            renamed += 1;

                            // Remove the old folders this left empty
                            remove_emptied_folders(&layout.root_for(old_rel_path), &old_local_path);
                        } else {
                            // Old file doesn't exist locally, download the new one
                            let dest = layout.local_path(&relative_path);
                            download_file(&client, git_ref, &relative_path, &dest, token).await?;
                            downloaded += 1;
                        }
                    }
                }
            }
            _ => {
                skipped += 1;
            }
        }
    }

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "complete".to_string(),
        message: format!(
            "Sync complete! Downloaded: {}, Deleted: {}, Renamed: {}, Skipped: {}",
            downloaded, deleted, renamed, skipped
        ),
        current: None,
        total: None,
    });

    Ok(SyncResult {
        files_downloaded: downloaded,
        files_deleted: deleted,
        files_renamed: renamed,
        files_skipped: skipped,
        new_commit_sha: latest_sha,
        pack_folder: None,
    })
}

/// Run full sync (compare all files)
async fn run_full_sync(
    layout: &Layout,
    git_ref: &str,
    last_sync_commit: Option<&str>,
    token: &Option<String>,
    window: &Reporter,
) -> Result<SyncResult, String> {

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "fetching".to_string(),
        message: "Fetching repository tree (this may take a while)...".to_string(),
        current: None,
        total: None,
    });

    // Fetch GitHub tree
    let (remote_files, commit_sha) = fetch_github_tree(git_ref, token).await?;
    // Count excluding user-customs and hidden files for accurate comparison
    let remote_count = counted_repo_files(&remote_files, layout.syncs_mods());

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: format!("Found {} files in repository", remote_count),
        current: None,
        total: None,
    });

    // Build local file map
    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: "Scanning local files (this may take a few minutes)...".to_string(),
        current: None,
        total: None,
    });

    let local_files = build_local_file_map_in(&layout)?;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: format!("Found {} local files (excluding user-customs)...", local_files.len()),
        current: None,
        total: None,
    });

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "comparing".to_string(),
        message: "Comparing file hashes...".to_string(),
        current: None,
        total: None,
    });

    // Determine files to download (new or modified)
    let mut files_to_download: Vec<(String, bool)> = Vec::new(); // (path, is_disabled)
    let total_to_compare = remote_files.len();
    let mut compared = 0;

    for (path, remote_sha) in &remote_files {
        // Emit progress every 1000 files
        compared += 1;
        if compared % 1000 == 0 {
            let percent = (compared * 100) / total_to_compare;
            let _ = window.emit("sync-progress", SyncProgressPayload {
                stage: "comparing".to_string(),
                message: format!("Comparing file hashes ({}/{}) {}%...", compared, total_to_compare, percent),
                current: Some(compared as u32),
                total: Some(total_to_compare as u32),
            });
        }
        if sync_skips(layout.syncs_mods(), path) {
            continue;
        }

        // Check normal path
        if local_files.contains_key(path) {
            // File exists - check SHA with normalization support
            let local_path = layout.local_path(path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(remote_sha)) {
                if &local_sha == remote_sha {
                    continue; // Up to date (raw or normalized match)
                }
            }
            files_to_download.push((path.clone(), false));
            continue;
        }

        // Check disabled version
        let disabled_path = get_disabled_path(path);
        if local_files.contains_key(&disabled_path) {
            // Disabled file exists - check SHA with normalization support
            let local_path = layout.local_path(&disabled_path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(remote_sha)) {
                if &local_sha == remote_sha {
                    continue; // Up to date (disabled, raw or normalized match)
                }
            }
            files_to_download.push((path.clone(), true)); // Download to disabled path
            continue;
        }

        // File doesn't exist locally
        files_to_download.push((path.clone(), false));
    }

    // Determine files to delete (files the pack put there that it no longer has)
    let ownership = pack_ownership(&remote_files, &commit_sha, last_sync_commit, token, window).await;
    let files_to_delete = select_files_to_delete(&local_files, &remote_files, &ownership, true, layout.syncs_mods());

    let download_count = files_to_download.len() as u32;
    let delete_count = files_to_delete.len() as u32;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "comparing".to_string(),
        message: format!("Changes: {} to download, {} to delete", download_count, delete_count),
        current: None,
        total: None,
    });

    // Download files
    let client = Client::new();
    let mut downloaded: u32 = 0;

    for (i, (path, is_disabled)) in files_to_download.iter().enumerate() {
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "downloading".to_string(),
            message: format!("Downloading: {}", path),
            current: Some(i as u32 + 1),
            total: Some(download_count),
        });

        let dest_path = if *is_disabled {
            layout.local_path(&get_disabled_path(path))
        } else {
            layout.local_path(path)
        };

        download_file(&client, git_ref, path, &dest_path, token).await?;
        downloaded += 1;
    }

    // Delete files
    let mut deleted: u32 = 0;

    for (i, path) in files_to_delete.iter().enumerate() {
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "deleting".to_string(),
            message: format!("Deleting: {}", path),
            current: Some(i as u32 + 1),
            total: Some(delete_count),
        });

        let file_path = layout.local_path(path);
        if file_path.exists() {
            fs::remove_file(&file_path)
                .map_err(|e| format!("Failed to delete {}: {}", path, e))?;
            deleted += 1;

            remove_emptied_folders(&layout.root_for(path), &file_path);
        }
    }

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "complete".to_string(),
        message: format!("Sync complete! Downloaded: {}, Deleted: {}", downloaded, deleted),
        current: None,
        total: None,
    });

    Ok(SyncResult {
        files_downloaded: downloaded,
        files_deleted: deleted,
        files_renamed: 0,
        files_skipped: 0,
        new_commit_sha: commit_sha,
        pack_folder: None,
    })
}

/// Run post-sync verification scan to find discrepancies (does NOT fix them)
#[tauri::command]
pub async fn run_verification_scan(
    textures_dir: String,
    github_token: Option<String>,
    last_sync_commit: Option<String>,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<VerificationResult, String> {
    let window = Reporter::from(window);
    let (layout, git_ref, last_sync_commit) = resolve_target(&textures_dir, pack.as_ref(), last_sync_commit)?;
    let git_ref = git_ref.as_str();

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "verifying".to_string(),
        message: "Fetching repository file list...".to_string(),
        current: None,
        total: None,
    });

    // Fetch full repo tree
    let (remote_files, commit_sha) = fetch_github_tree(git_ref, &github_token).await?;

    // Count remote files excluding user-customs and hidden files
    let remote_file_count = counted_repo_files(&remote_files, layout.syncs_mods());

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "verifying".to_string(),
        message: format!("Scanning local files and computing hashes (this may take a few minutes)..."),
        current: None,
        total: None,
    });

    // Build local file map (with hashes)
    let local_files = build_local_file_map_in(&layout)?;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "verifying".to_string(),
        message: format!("Comparing {} local files against {} repo files (this may take a few minutes)...", local_files.len(), remote_file_count),
        current: None,
        total: None,
    });

    // Find files that need to be downloaded (missing or hash mismatch)
    let mut files_to_download: Vec<VerificationFile> = Vec::new();

    for (repo_path, repo_sha) in &remote_files {
        if sync_skips(layout.syncs_mods(), repo_path) {
            continue;
        }

        // Check if normal version exists and matches
        if local_files.contains_key(repo_path) {
            // File exists - check SHA with normalization support
            let local_path = layout.local_path(repo_path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(repo_sha)) {
                if &local_sha == repo_sha {
                    continue; // File exists and matches (raw or normalized)
                }
            }
            // Hash mismatch - need to re-download
            files_to_download.push(VerificationFile {
                path: repo_path.clone(),
                to_disabled: false,
            });
            continue;
        }

        // Check if disabled version exists and matches
        let disabled_path = get_disabled_path(repo_path);
        if local_files.contains_key(&disabled_path) {
            // Disabled file exists - check SHA with normalization support
            let local_path = layout.local_path(&disabled_path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(repo_sha)) {
                if &local_sha == repo_sha {
                    continue; // Disabled version exists and matches (raw or normalized)
                }
            }
            // Disabled version has wrong hash - re-download to disabled path
            files_to_download.push(VerificationFile {
                path: repo_path.clone(),
                to_disabled: true,
            });
            continue;
        }

        // File doesn't exist locally at all
        files_to_download.push(VerificationFile {
            path: repo_path.clone(),
            to_disabled: false,
        });
    }

    // Find files that need to be deleted (files the pack put there that it no longer has)
    let ownership = pack_ownership(&remote_files, &commit_sha, last_sync_commit.as_deref(), &github_token, &window).await;
    let files_to_delete = select_files_to_delete(&local_files, &remote_files, &ownership, false, layout.syncs_mods());

    let has_discrepancies = !files_to_download.is_empty() || !files_to_delete.is_empty();

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "verifying".to_string(),
        message: if has_discrepancies {
            format!("Found {} files to download, {} files to delete", files_to_download.len(), files_to_delete.len())
        } else {
            "Verification complete - no discrepancies found!".to_string()
        },
        current: None,
        total: None,
    });

    Ok(VerificationResult {
        files_to_download,
        files_to_delete,
        has_discrepancies,
    })
}

/// Apply verification fixes after user approval
#[tauri::command]
pub async fn apply_verification_fixes(
    textures_dir: String,
    files_to_download: Vec<VerificationFile>,
    files_to_delete: Vec<String>,
    github_token: Option<String>,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<(u32, u32), String> {
    let window = Reporter::from(window);
    let (layout, git_ref, _) = resolve_target(&textures_dir, pack.as_ref(), None)?;
    let git_ref = git_ref.as_str();
    let _lock = lock_for(&layout, "verification fixes")?;
    let client = Client::new();

    let mut downloaded: u32 = 0;
    let mut deleted: u32 = 0;
    let mut dirs_removed: u32 = 0;

    // Download missing/mismatched files
    if !files_to_download.is_empty() {
        let total = files_to_download.len() as u32;
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "verifying".to_string(),
            message: format!("Downloading {} files...", total),
            current: None,
            total: None,
        });

        for (i, file) in files_to_download.iter().enumerate() {
            let _ = window.emit("sync-progress", SyncProgressPayload {
                stage: "verifying".to_string(),
                message: format!("Downloading: {}", file.path),
                current: Some(i as u32 + 1),
                total: Some(total),
            });

            let dest_path = if file.to_disabled {
                layout.local_path(&get_disabled_path(&file.path))
            } else {
                layout.local_path(&file.path)
            };

            download_file(&client, git_ref, &file.path, &dest_path, &github_token).await?;
            downloaded += 1;
        }
    }

    // Delete orphaned files
    if !files_to_delete.is_empty() {
        let total = files_to_delete.len() as u32;
        for (i, path) in files_to_delete.iter().enumerate() {
            let _ = window.emit("sync-progress", SyncProgressPayload {
                stage: "verifying".to_string(),
                message: format!("Deleting: {}", path),
                current: Some(i as u32 + 1),
                total: Some(total),
            });

            let file_path = layout.local_path(path);
            if file_path.exists() {
                fs::remove_file(&file_path)
                    .map_err(|e| format!("Failed to delete {}: {}", path, e))?;
                deleted += 1;

                dirs_removed += remove_emptied_folders(&layout.root_for(path), &file_path);
            }
        }
    }

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "verifying".to_string(),
        message: format!("Removed {} empty directories", dirs_removed),
        current: None,
        total: None,
    });

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "complete".to_string(),
        message: format!("Verification fixes applied! Downloaded: {}, Deleted: {}", downloaded, deleted),
        current: None,
        total: None,
    });

    Ok((downloaded, deleted))
}

/// Run the sync operation (does NOT run verification - call run_verification_scan separately)
#[tauri::command]
pub async fn run_sync(
    textures_dir: String,
    last_sync_commit: Option<String>,
    github_token: Option<String>,
    full_sync: bool,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<SyncResult, String> {
    sync_pack(textures_dir, last_sync_commit, github_token, full_sync, pack, &Reporter::from(window)).await
}

/// The sync the window's Run Sync runs, reporting to `window` (the window, or standard output for
/// a headless run).
pub async fn sync_pack(
    textures_dir: String,
    last_sync_commit: Option<String>,
    github_token: Option<String>,
    full_sync: bool,
    pack: Option<PackTarget>,
    window: &Reporter,
) -> Result<SyncResult, String> {
    let (layout, git_ref, last_sync_commit) = resolve_target(&textures_dir, pack.as_ref(), last_sync_commit)?;
    let git_ref = git_ref.as_str();
    let _lock = lock_for(&layout, "sync")?;
    let mut result = if full_sync || last_sync_commit.is_none() {
        run_full_sync(&layout, git_ref, last_sync_commit.as_deref(), &github_token, window).await?
    } else {
        // Try incremental sync, fall back to full sync if it fails (e.g., commit not found or too many changes)
        match run_incremental_sync(&layout, git_ref, last_sync_commit.as_ref().unwrap(), &github_token, window).await {
            Ok(r) => r,
            Err(e) if e.contains("404") || e.contains("Not Found") => {
                let _ = window.emit("sync-progress", SyncProgressPayload {
                    stage: "fetching".to_string(),
                    message: "Previous sync commit not found, running full sync...".to_string(),
                    current: None,
                    total: None,
                });
                run_full_sync(&layout, git_ref, last_sync_commit.as_deref(), &github_token, window).await?
            }
            Err(e) if e.contains("NOT_NEWER") => {
                let _ = window.emit("sync-progress", SyncProgressPayload {
                    stage: "fetching".to_string(),
                    message: "The release asked for is not newer than the textures installed, so every file is compared (full sync)...".to_string(),
                    current: None,
                    total: None,
                });
                run_full_sync(&layout, git_ref, last_sync_commit.as_deref(), &github_token, window).await?
            }
            Err(e) if e.contains("TRUNCATED") => {
                let _ = window.emit("sync-progress", SyncProgressPayload {
                    stage: "fetching".to_string(),
                    message: "Too many changes since last sync (300+), running full sync...".to_string(),
                    current: None,
                    total: None,
                });
                run_full_sync(&layout, git_ref, last_sync_commit.as_deref(), &github_token, window).await?
            }
            Err(e) => return Err(e),
        }
    };
    result.pack_folder = finish_pack_sync(&layout, git_ref, &result.new_commit_sha, &github_token).await?;

    // Sync portion complete - verification will be triggered separately by frontend
    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "sync_complete".to_string(),
        message: format!(
            "Sync complete! Downloaded: {}, Deleted: {}, Renamed: {}. Running verification...",
            result.files_downloaded, result.files_deleted, result.files_renamed
        ),
        current: None,
        total: None,
    });

    Ok(result)
}

/// Check sync status without making changes
#[tauri::command]
pub async fn check_sync_status(
    textures_dir: String,
    last_sync_commit: Option<String>,
    github_token: Option<String>,
    pack: Option<PackTarget>,
) -> Result<SyncStatusResult, String> {
    let (git_ref, last_sync_commit) = match &pack {
        None => ("main".to_string(), last_sync_commit),
        Some(p) => {
            let (_, git_ref, last) = resolve_target(&textures_dir, Some(p), last_sync_commit)?;
            (git_ref, last)
        }
    };
    // Get the ref's commit details
    let (latest_sha, latest_date) = get_commit_details_with_token(&git_ref, &github_token).await?;

    let has_changes = match &last_sync_commit {
        Some(last) if last == &latest_sha => false,
        _ => true,
    };

    Ok(SyncStatusResult {
        latest_commit_sha: latest_sha,
        latest_commit_date: latest_date,
        last_sync_commit,
        has_changes,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncStatusResult {
    pub latest_commit_sha: String,
    pub latest_commit_date: String,
    pub last_sync_commit: Option<String>,
    pub has_changes: bool,
}

/// Quick count check - compares file counts without computing SHA hashes
#[tauri::command]
pub async fn run_quick_count_check(
    textures_dir: String,
    github_token: Option<String>,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<QuickCheckResult, String> {
    quick_count_check(textures_dir, github_token, pack, &Reporter::from(window)).await
}

/// The file-count check after a sync, reporting to `window`.
pub async fn quick_count_check(
    textures_dir: String,
    github_token: Option<String>,
    pack: Option<PackTarget>,
    window: &Reporter,
) -> Result<QuickCheckResult, String> {
    let (layout, git_ref, _) = resolve_target(&textures_dir, pack.as_ref(), None)?;
    let git_ref = git_ref.as_str();

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "counting".to_string(),
        message: "Fetching remote count...".to_string(),
        current: None,
        total: None,
    });

    // Fetch remote tree and count (excluding user-customs)
    let (remote_files, _) = fetch_github_tree(git_ref, &github_token).await?;
    let remote_count = counted_repo_files(&remote_files, layout.syncs_mods());

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "counting".to_string(),
        message: format!("Remote: {} files. Counting local files...", remote_count),
        current: None,
        total: None,
    });

    // Count local files in the pack's folders (fast, no SHA)
    let local_count = count_local_files_in(&layout, &PackOwnership::new(&remote_files, None))?;

    let counts_match = local_count == remote_count;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "counting".to_string(),
        message: format!("Local: {} files, Remote: {} files. Match: {}", local_count, remote_count, counts_match),
        current: None,
        total: None,
    });

    Ok(QuickCheckResult {
        local_count,
        remote_count,
        counts_match,
    })
}

/// Analyze what a full sync would do (without actually performing it)
#[tauri::command]
pub async fn analyze_full_sync(
    textures_dir: String,
    github_token: Option<String>,
    last_sync_commit: Option<String>,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<SyncAnalysis, String> {
    let window = Reporter::from(window);
    let (layout, git_ref, last_sync_commit) = resolve_target(&textures_dir, pack.as_ref(), last_sync_commit)?;
    let git_ref = git_ref.as_str();

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "fetching".to_string(),
        message: "Fetching repository tree (this may take a while)...".to_string(),
        current: None,
        total: None,
    });

    // Fetch GitHub tree
    let (remote_files, commit_sha) = fetch_github_tree(git_ref, &github_token).await?;
    let remote_count = counted_repo_files(&remote_files, layout.syncs_mods());

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: format!("Found {} files in repository", remote_count),
        current: None,
        total: None,
    });

    // Build local file map
    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: "Scanning local files (this may take a few minutes)...".to_string(),
        current: None,
        total: None,
    });

    let local_files = build_local_file_map_in(&layout)?;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "scanning".to_string(),
        message: format!("Found {} local files (excluding user-customs)...", local_files.len()),
        current: None,
        total: None,
    });

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "comparing".to_string(),
        message: "Comparing file hashes...".to_string(),
        current: None,
        total: None,
    });

    // Categorize files
    let mut files_to_add: Vec<SyncFile> = Vec::new();
    let mut files_to_replace: Vec<SyncFile> = Vec::new();
    let total_to_compare = remote_files.len();
    let mut compared = 0;

    for (path, remote_sha) in &remote_files {
        compared += 1;
        if compared % 1000 == 0 {
            let percent = (compared * 100) / total_to_compare;
            let _ = window.emit("sync-progress", SyncProgressPayload {
                stage: "comparing".to_string(),
                message: format!("Comparing file hashes ({}/{}) {}%...", compared, total_to_compare, percent),
                current: Some(compared as u32),
                total: Some(total_to_compare as u32),
            });
        }

        if sync_skips(layout.syncs_mods(), path) {
            continue;
        }

        // Check normal path
        if local_files.contains_key(path) {
            let local_path = layout.local_path(path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(remote_sha)) {
                if &local_sha == remote_sha {
                    continue; // Up to date
                }
            }
            // File exists but different - will be REPLACED
            files_to_replace.push(SyncFile { path: path.clone(), to_disabled: false });
            continue;
        }

        // Check disabled version
        let disabled_path = get_disabled_path(path);
        if local_files.contains_key(&disabled_path) {
            let local_path = layout.local_path(&disabled_path);
            if let Ok(local_sha) = compute_git_blob_sha_with_normalization(&local_path, Some(remote_sha)) {
                if &local_sha == remote_sha {
                    continue; // Up to date (disabled)
                }
            }
            // Disabled file exists but different - will be REPLACED
            files_to_replace.push(SyncFile { path: path.clone(), to_disabled: true });
            continue;
        }

        // File doesn't exist locally - will be ADDED
        files_to_add.push(SyncFile { path: path.clone(), to_disabled: false });
    }

    // Determine files to delete (files the pack put there that it no longer has)
    let ownership = pack_ownership(&remote_files, &commit_sha, last_sync_commit.as_deref(), &github_token, &window).await;
    let files_to_delete = select_files_to_delete(&local_files, &remote_files, &ownership, true, layout.syncs_mods());

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "analysis_complete".to_string(),
        message: format!(
            "Analysis complete: {} new, {} to replace, {} to delete",
            files_to_add.len(), files_to_replace.len(), files_to_delete.len()
        ),
        current: None,
        total: None,
    });

    Ok(SyncAnalysis {
        files_to_add,
        files_to_replace,
        files_to_delete,
        commit_sha,
    })
}

/// Execute sync with pre-analyzed file lists (skips analysis phase)
#[tauri::command]
pub async fn execute_analyzed_sync(
    textures_dir: String,
    files_to_add: Vec<SyncFile>,
    files_to_replace: Vec<SyncFile>,
    files_to_delete: Vec<String>,
    commit_sha: String,
    github_token: Option<String>,
    pack: Option<PackTarget>,
    window: Window,
) -> Result<SyncResult, String> {
    let window = Reporter::from(window);
    let (layout, git_ref, _) = resolve_target(&textures_dir, pack.as_ref(), None)?;
    let git_ref = git_ref.as_str();
    let _lock = lock_for(&layout, "sync")?;

    // Combine add and replace into single download list
    let mut files_to_download: Vec<SyncFile> = Vec::new();
    files_to_download.extend(files_to_add);
    files_to_download.extend(files_to_replace);

    let download_count = files_to_download.len() as u32;
    let delete_count = files_to_delete.len() as u32;

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "syncing".to_string(),
        message: format!("Starting sync: {} to download, {} to delete", download_count, delete_count),
        current: None,
        total: None,
    });

    // Download files
    let client = Client::new();
    let mut downloaded: u32 = 0;

    for (i, file) in files_to_download.iter().enumerate() {
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "downloading".to_string(),
            message: format!("Downloading: {}", file.path),
            current: Some(i as u32 + 1),
            total: Some(download_count),
        });

        let dest_path = if file.to_disabled {
            layout.local_path(&get_disabled_path(&file.path))
        } else {
            layout.local_path(&file.path)
        };

        download_file(&client, git_ref, &file.path, &dest_path, &github_token).await?;
        downloaded += 1;
    }

    // Delete files
    let mut deleted: u32 = 0;

    for (i, path) in files_to_delete.iter().enumerate() {
        let _ = window.emit("sync-progress", SyncProgressPayload {
            stage: "deleting".to_string(),
            message: format!("Deleting: {}", path),
            current: Some(i as u32 + 1),
            total: Some(delete_count),
        });

        let file_path = layout.local_path(path);
        if file_path.exists() {
            fs::remove_file(&file_path)
                .map_err(|e| format!("Failed to delete {}: {}", path, e))?;
            deleted += 1;

            remove_emptied_folders(&layout.root_for(path), &file_path);
        }
    }

    let _ = window.emit("sync-progress", SyncProgressPayload {
        stage: "complete".to_string(),
        message: format!(
            "Sync complete! Downloaded: {}, Deleted: {}",
            downloaded, deleted
        ),
        current: None,
        total: None,
    });

    let pack_folder = finish_pack_sync(&layout, git_ref, &commit_sha, &github_token).await?;

    Ok(SyncResult {
        files_downloaded: downloaded,
        files_deleted: deleted,
        files_renamed: 0,
        files_skipped: 0,
        new_commit_sha: commit_sha,
        pack_folder,
    })
}

/// The layout, the ref to sync to, and the last synced commit for a sync command.
/// The PCSX2 target (no pack) syncs `main` under `<dir>/<SLUS>`, as it always has. The
/// PenguinScreen2 target syncs the pack's ref into its pack folder, and its own install
/// record names the last synced commit.
fn resolve_target(
    textures_dir: &str,
    pack: Option<&PackTarget>,
    last_sync_commit: Option<String>,
) -> Result<(Layout, String, Option<String>), String> {
    let layout = Layout::resolve(&PathBuf::from(textures_dir), pack)?;
    match pack {
        None => Ok((layout, "main".to_string(), last_sync_commit)),
        Some(p) => {
            let recorded = read_marker(layout.slus(), &p.base).map(|m| m.commit);
            Ok((layout, p.git_ref.clone(), recorded.or(last_sync_commit)))
        }
    }
}

/// The PenguinScreen2 target holds the pack's lock while it changes files.
fn lock_for(layout: &Layout, purpose: &str) -> Result<Option<PackLock>, String> {
    match layout {
        Layout::Slus { .. } => Ok(None),
        Layout::Pack { slus, base, .. } => acquire_lock(slus, base, purpose).map(Some),
    }
}

/// After a PenguinScreen2 sync: name the pack folder after the version now installed.
async fn finish_pack_sync(layout: &Layout, git_ref: &str, commit_sha: &str, token: &Option<String>) -> Result<Option<String>, String> {
    let (slus, base) = match layout {
        Layout::Slus { .. } => return Ok(None),
        Layout::Pack { slus, base, .. } => (slus, base),
    };
    let (_, commit_date) = get_commit_details_with_token(commit_sha, token).await?;
    let version = pack_version(git_ref, commit_sha, &commit_date);
    let folder = pack_folder_name(base, &version)?;
    finish_sync(slus, base, &PackMarker {
        base: base.clone(),
        git_ref: git_ref.to_string(),
        commit: commit_sha.to_string(),
        version,
        folder: folder.clone(),
    })?;
    Ok(Some(folder))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_incremental_sync_runs_only_toward_a_newer_or_the_same_commit() {
        // An older target is "behind": GitHub lists no files, so an incremental sync would change
        // nothing while renaming the pack for the older release.
        assert!(super::incremental_applies(Some("ahead")));
        assert!(super::incremental_applies(Some("identical")));
        assert!(!super::incremental_applies(Some("behind")), "an older target must compare every file");
        assert!(!super::incremental_applies(Some("diverged")));
        assert!(!super::incremental_applies(None), "no status from GitHub: compare every file");
        let answer: super::CompareResponse = serde_json::from_str(r#"{"status":"behind","files":[]}"#).unwrap();
        assert_eq!(answer.status.as_deref(), Some("behind"));
    }

    #[test]
    fn the_request_limit_is_said_plainly_with_when_to_try_again() {
        let none = super::rate_limit_sentence(403, Some("0"), Some("1000600"), 1000000, false).unwrap();
        assert!(none.contains("60 requests an hour without a token") && none.contains("about 10 minutes"), "{none}");
        let with = super::rate_limit_sentence(429, Some("0"), Some("1000030"), 1000000, true).unwrap();
        assert!(with.contains("for your token") && with.contains("about a minute"), "{with}");
        let unknown = super::rate_limit_sentence(403, Some("0"), None, 1000000, false).unwrap();
        assert!(unknown.contains("up to an hour"), "{unknown}");
        // Any other refusal keeps the existing message.
        assert_eq!(super::rate_limit_sentence(403, Some("12"), Some("1000600"), 1000000, false), None);
        assert_eq!(super::rate_limit_sentence(404, Some("0"), Some("1000600"), 1000000, false), None);
        assert_eq!(super::rate_limit_sentence(500, None, None, 1000000, false), None);
    }

    use super::*;
    use std::collections::BTreeSet;

    // The pack as the repository ships it now, and the extra files it shipped at
    // the version the player last synced to.
    const PACK_NOW: &[&str] = &[
        "JSGME README.txt",
        "replacements/teams/a.png",
        "replacements/teams/b.png",
        "alternates/c.png",
    ];
    const PACK_BEFORE_ONLY: &[&str] = &[
        "replacements/teams/stale.png",
        "replacements/old-folder/z.png",
    ];

    // Files in the game's texture folder that the pack never put there.
    const NOT_THE_PACKS: &[&str] = &[
        "dumps/x.png",
        "dumps/sub/x2.png",
        "replacements/user-customs/u.png",
        "replacements/user-customs/.notes",
        "replacements/my-pack--v1/y.png",
    ];
    const EMPTY_PLAYER_FOLDER: &str = "replacements/my-empty-pack--v2";

    fn tree(paths: &[&str]) -> HashMap<String, String> {
        paths.iter().map(|p| (p.to_string(), compute_sha_for_content(p.as_bytes()))).collect()
    }

    /// A texture folder after a sync to the previous pack version, plus the
    /// emulator's dumps and the player's own folders. b.png is disabled by the player.
    fn fixture(name: &str) -> (PathBuf, PathBuf) {
        let textures = std::env::temp_dir().join(format!("sync-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&textures);
        let slus = textures.join(SLUS_FOLDER);
        let mut files: Vec<String> = PACK_NOW.iter().chain(PACK_BEFORE_ONLY).chain(NOT_THE_PACKS).map(|p| p.to_string()).collect();
        files.retain(|p| p != "replacements/teams/b.png");
        files.push("replacements/teams/-b.png".to_string());
        for rel in &files {
            let path = slus.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let content = if rel.ends_with("-b.png") { "replacements/teams/b.png" } else { rel.as_str() };
            fs::write(&path, content).unwrap();
        }
        fs::create_dir_all(slus.join(EMPTY_PLAYER_FOLDER)).unwrap();
        (textures, slus)
    }

    fn sorted(v: Vec<String>) -> Vec<String> {
        v.into_iter().collect::<BTreeSet<_>>().into_iter().collect()
    }

    fn expected_deletions() -> Vec<String> {
        sorted(PACK_BEFORE_ONLY.iter().map(|p| p.to_string()).collect())
    }

    fn assert_player_files_kept(slus: &Path) {
        for rel in NOT_THE_PACKS {
            assert!(slus.join(rel).is_file(), "sync removed {}, which the pack never put there", rel);
        }
        assert!(slus.join(EMPTY_PLAYER_FOLDER).is_dir(), "sync removed the player's empty folder {}", EMPTY_PLAYER_FOLDER);
        assert!(slus.join("replacements/teams/-b.png").is_file(), "sync removed the player's disabled pack file");
    }

    // --- the seam: how each test reaches the sync code -------------------------

    fn full_sync_deletions(local: &HashMap<String, String>, now: &HashMap<String, String>, before: &HashMap<String, String>, drop_disabled: bool) -> Vec<String> {
        let ownership = PackOwnership::new(now, Some(before.keys().cloned().collect()));
        select_files_to_delete(local, now, &ownership, drop_disabled, false)
    }

    fn cleanup_after_sync(slus: &Path, deleted: &[String]) {
        for rel in deleted {
            remove_emptied_folders(slus, &slus.join(rel));
        }
    }

    fn count_for_quick_check(textures: &Path, now: &HashMap<String, String>) -> usize {
        count_local_files(textures, &PackOwnership::new(now, None)).unwrap()
    }

    // --- the tests ---------------------------------------------------------------

    fn run_full_sync_on_disk(name: &str, drop_disabled: bool) {
        let (textures, slus) = fixture(name);
        let local = build_local_file_map(&textures).unwrap();
        let mut before = tree(PACK_NOW);
        before.extend(tree(PACK_BEFORE_ONLY));
        let deletions = sorted(full_sync_deletions(&local, &tree(PACK_NOW), &before, drop_disabled));
        println!("{}: full sync would delete {:?}", name, deletions);
        for rel in &deletions {
            fs::remove_file(slus.join(rel)).unwrap();
        }
        cleanup_after_sync(&slus, &deletions);
        assert_eq!(deletions, expected_deletions(), "a full sync must delete exactly the files the pack stopped shipping");
        assert_player_files_kept(&slus);
        assert!(!slus.join("replacements/old-folder").exists(), "the folder the pack dropped is left behind");
        assert!(slus.join("replacements/teams/a.png").is_file());
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn full_sync_removes_only_files_the_pack_put_there() {
        run_full_sync_on_disk("full", true);
    }

    #[test]
    fn verification_removes_only_files_the_pack_put_there() {
        run_full_sync_on_disk("verify", false);
    }

    #[test]
    fn incremental_sync_cleanup_leaves_player_folders_alone() {
        // The compare API reports the pack's removed files; the incremental sync
        // deletes those, then the after-sync cleanup runs.
        let (textures, slus) = fixture("incremental");
        let removed: Vec<String> = PACK_BEFORE_ONLY.iter().map(|p| p.to_string()).collect();
        for rel in &removed {
            fs::remove_file(slus.join(rel)).unwrap();
        }
        cleanup_after_sync(&slus, &removed);
        assert_player_files_kept(&slus);
        assert!(!slus.join("replacements/old-folder").exists(), "the folder the pack dropped is left behind");
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn quick_count_ignores_files_outside_the_pack() {
        // A texture folder fully synced to the pack as it is now, with the
        // emulator's dumps and the player's folders beside it.
        let (textures, slus) = fixture("count");
        for rel in PACK_BEFORE_ONLY {
            fs::remove_file(slus.join(rel)).unwrap();
        }
        let now = tree(PACK_NOW);
        let remote_count = counted_repo_files(&now, false);
        let local_count = count_for_quick_check(&textures, &now);
        println!("count: local {} remote {}", local_count, remote_count);
        assert_eq!(local_count, remote_count, "files the pack never owned make the count disagree and prompt a full sync");
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn quick_count_agrees_when_the_pack_ships_a_junk_named_file() {
        // The Madden 09 Deluxe pack ships replacements/portraits/sept 26 portraits/Thumbs.db: after a
        // sync it is on disk, the local count skips its name, so the repository count must too.
        let (textures, slus) = fixture("junk");
        for rel in PACK_BEFORE_ONLY {
            fs::remove_file(slus.join(rel)).unwrap();
        }
        let shipped = "replacements/portraits/sept 26 portraits/Thumbs.db";
        fs::create_dir_all(slus.join(shipped).parent().unwrap()).unwrap();
        fs::write(slus.join(shipped), shipped).unwrap();
        let mut paths: Vec<&str> = PACK_NOW.to_vec();
        paths.push(shipped);
        let now = tree(&paths);
        let local_count = count_for_quick_check(&textures, &now);
        let remote_count = counted_repo_files(&now, false);
        println!("junk: local {} remote {}", local_count, remote_count);
        assert_eq!(local_count, remote_count, "a junk-named file the pack ships makes every sync report a count mismatch");
        assert!(remote_count > 0);
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn fixture_positive_control() {
        // The scan sees the files the tests protect, so a pass is not a blind spot.
        let (textures, _slus) = fixture("control");
        let local = build_local_file_map(&textures).unwrap();
        let seen: HashSet<&str> = local.keys().map(|k| k.as_str()).collect();
        for rel in ["dumps/x.png", "dumps/sub/x2.png", "replacements/my-pack--v1/y.png", "replacements/teams/stale.png", "replacements/old-folder/z.png"] {
            assert!(seen.contains(rel), "the local scan does not see {}", rel);
        }
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn full_sync_without_the_last_synced_version_keeps_unknown_folders() {
        // When the last synced version cannot be read, only folders the pack has
        // now are cleaned: a folder it dropped is indistinguishable from a player's.
        let (textures, _slus) = fixture("no-previous");
        let local = build_local_file_map(&textures).unwrap();
        let now = tree(PACK_NOW);
        let ownership = PackOwnership::new(&now, None);
        let deletions = sorted(select_files_to_delete(&local, &now, &ownership, true, false));
        assert_eq!(deletions, vec!["replacements/teams/stale.png".to_string()]);
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn disabled_copy_of_a_dropped_pack_file_is_deleted() {
        let mut local = tree(PACK_NOW);
        local.insert("replacements/old-folder/-z.png".to_string(), String::new());
        local.insert("dumps/-x.png".to_string(), String::new());
        let now = tree(PACK_NOW);
        let mut before = tree(PACK_NOW);
        before.extend(tree(PACK_BEFORE_ONLY));
        let deletions = full_sync_deletions(&local, &now, &before, true);
        assert_eq!(deletions, vec!["replacements/old-folder/-z.png".to_string()]);
    }

    #[test]
    fn emptied_folder_removal_stops_at_a_folder_with_content() {
        let (textures, slus) = fixture("walk-up");
        fs::write(slus.join("replacements/old-folder/Thumbs.db"), "junk").unwrap();
        fs::remove_file(slus.join("replacements/old-folder/z.png")).unwrap();
        let removed = remove_emptied_folders(&slus, &slus.join("replacements/old-folder/z.png"));
        assert_eq!(removed, 1, "only the emptied folder goes; replacements/ still has content");
        assert!(!slus.join("replacements/old-folder").exists());
        assert!(slus.join("replacements").is_dir());
        // A folder with a file the sync did not remove stays.
        fs::remove_file(slus.join("replacements/teams/a.png")).unwrap();
        assert_eq!(remove_emptied_folders(&slus, &slus.join("replacements/teams/a.png")), 0);
        assert!(slus.join("replacements/teams/-b.png").is_file());
        let _ = fs::remove_dir_all(&textures);
    }

    // --- the PenguinScreen2 target ---------------------------------------------------

    const PS2_BASE: &str = "madden09deluxe-0-6-1";
    const PS2_FOLDER: &str = "madden09deluxe-0-6-1--v0.6.1-beta";

    /// An emulator texture folder with this pack installed, another version's pack, the
    /// emulator's dumps, and the pack's other files beside replacements/.
    fn ps2_fixture(name: &str) -> (PathBuf, PathBuf) {
        let textures = std::env::temp_dir().join(format!("sync-ps2-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&textures);
        let slus = textures.join(SLUS_FOLDER);
        let files = [
            format!("replacements/{}/teams/a.png", PS2_FOLDER),
            format!("replacements/{}/teams/stale.png", PS2_FOLDER),
            format!("replacements/{}/- 1 2 user-customs/u.png", PS2_FOLDER),
            format!("{}/alternates/c.png", PS2_BASE),
            format!("{}/JSGME README.txt", PS2_BASE),
            format!("{}/MODS/m/replacements/x.png", PS2_BASE),
            format!("{}/.pack-install.json", PS2_BASE),
            "replacements/madden09deluxe-0-6--v0.6-beta/teams/a.png".to_string(),
            "replacements/my-pack--v1/y.png".to_string(),
            "dumps/d.png".to_string(),
        ];
        for rel in &files {
            let path = slus.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, rel).unwrap();
        }
        (textures, slus)
    }

    fn ps2_layout(textures: &Path) -> Layout {
        let pack = PackTarget { base: PS2_BASE.to_string(), git_ref: "v0.6.1-beta".to_string() };
        Layout::resolve(textures, Some(&pack)).unwrap()
    }

    #[test]
    fn penguinscreen2_scan_sees_only_its_own_pack() {
        let (textures, _slus) = ps2_fixture("scan");
        let local = build_local_file_map_in(&ps2_layout(&textures)).unwrap();
        let keys: BTreeSet<String> = local.keys().cloned().collect();
        // MODS/ is the pack's too in this layout (2026-12-22): its mod files are synced.
        let want: BTreeSet<String> = ["replacements/teams/a.png", "replacements/teams/stale.png", "alternates/c.png", "MODS/m/replacements/x.png"]
            .iter().map(|s| s.to_string()).collect();
        assert_eq!(keys, want, "the scan must see this pack's files under the repository's own paths, and nothing else");
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn penguinscreen2_full_sync_touches_only_its_own_pack() {
        let (textures, slus) = ps2_fixture("full");
        let layout = ps2_layout(&textures);
        let local = build_local_file_map_in(&layout).unwrap();
        let now = tree(&["replacements/teams/a.png", "alternates/c.png", "JSGME README.txt", "MODS/m/replacements/x.png"]);
        let deletions = sorted(select_files_to_delete(&local, &now, &PackOwnership::new(&now, None), true, layout.syncs_mods()));
        assert_eq!(deletions, vec!["replacements/teams/stale.png".to_string()]);
        for rel in &deletions {
            let path = layout.local_path(rel);
            fs::remove_file(&path).unwrap();
            remove_emptied_folders(&layout.root_for(rel), &path);
        }
        assert!(!slus.join("replacements").join(PS2_FOLDER).join("teams/stale.png").exists());
        assert!(slus.join("replacements").join(PS2_FOLDER).join("teams/a.png").is_file());
        for kept in ["replacements/madden09deluxe-0-6--v0.6-beta/teams/a.png", "replacements/my-pack--v1/y.png", "dumps/d.png"] {
            assert!(slus.join(kept).is_file(), "sync touched {}", kept);
        }
        // A download lands in the pack folder, or beside replacements/ for the pack's other files.
        assert_eq!(layout.local_path("replacements/teams/new.png"), slus.join("replacements").join(PS2_FOLDER).join("teams/new.png"));
        assert_eq!(layout.local_path("alternates/new.png"), slus.join(PS2_BASE).join("alternates/new.png"));
        // The quick count agrees with the repository once the stale file is gone.
        let remote_count = counted_repo_files(&now, layout.syncs_mods());
        assert_eq!(count_local_files_in(&layout, &PackOwnership::new(&now, None)).unwrap(), remote_count);
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn mods_are_synced_only_in_the_penguinscreen2_layout() {
        let team = "MODS/Xbox Controls/replacements/- 1 2 user-customs/-1 XBOX/a.png";
        assert!(!sync_skips(true, team), "the PenguinScreen2 layout must sync the team's mod files");
        assert!(sync_skips(false, team), "the PCSX2 layout leaves MODS/ to JSGME");
        assert!(sync_skips(true, "MODS/Xbox Controls/.notes"), "hidden names under MODS/ stay out");
        assert!(sync_skips(true, "replacements/- 1 2 user-customs/u.png"), "the pack folder's user-customs is never synced");
        assert!(sync_skips(true, "replacements/MODS/x.png"), "only a top-level MODS/ is the pack's mods");
        assert!(!sync_skips(true, "alternates/c.png"));
    }

    #[test]
    fn penguinscreen2_sync_keeps_the_packs_mods_current() {
        // The team's mod files sit under MODS/<mod>/replacements/- 1 2 user-customs/. In the PenguinScreen2
        // layout a sync scans, prunes and counts them like the rest of the pack; a player's own mod folder
        // is never removed, and the pack folder's user-customs stays out.
        let (textures, slus) = ps2_fixture("mods");
        let layout = ps2_layout(&textures);
        let m = "MODS/Xbox Controls/replacements/- 1 2 user-customs/-1 XBOX";
        let (keep, old, new, mine) = (format!("{m}/keep.png"), format!("{m}/old.png"), format!("{m}/new.png"), "MODS/My Mod/replacements/mine.png".to_string());
        for rel in [&keep, &old, &mine] {
            let p = slus.join(PS2_BASE).join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, rel.as_str()).unwrap();
        }
        let local = build_local_file_map_in(&layout).unwrap();
        for seen in [&keep, &old, &mine] {
            assert!(local.contains_key(seen.as_str()), "the scan does not see {}", seen);
        }
        assert!(!local.keys().any(|k| k.ends_with("- 1 2 user-customs/u.png")), "the pack folder's user-customs must stay out");
        let now = tree(&["replacements/teams/a.png", "alternates/c.png", "MODS/m/replacements/x.png", keep.as_str(), new.as_str()]);
        assert_eq!(counted_repo_files(&now, true), 5);
        assert_eq!(counted_repo_files(&now, false), 2);
        let deletions = sorted(select_files_to_delete(&local, &now, &PackOwnership::new(&now, None), true, layout.syncs_mods()));
        assert_eq!(deletions, sorted(vec!["replacements/teams/stale.png".to_string(), old.clone()]), "a sync prunes the pack's own old mod file and nothing of the player's");
        for rel in &deletions {
            let path = layout.local_path(rel);
            fs::remove_file(&path).unwrap();
            remove_emptied_folders(&layout.root_for(rel), &path);
        }
        // A new mod file lands in the side folder's MODS/.
        assert_eq!(layout.local_path(&new), slus.join(PS2_BASE).join(&new));
        fs::write(layout.local_path(&new), new.as_str()).unwrap();
        assert!(slus.join(PS2_BASE).join(&mine).is_file(), "the player's own mod was removed");
        assert!(slus.join("replacements").join(PS2_FOLDER).join("- 1 2 user-customs/u.png").is_file());
        assert_eq!(count_local_files_in(&layout, &PackOwnership::new(&now, None)).unwrap(), counted_repo_files(&now, true));
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn penguinscreen2_emptied_folder_walk_stops_at_the_pack_folder() {
        let (textures, slus) = ps2_fixture("walk");
        let layout = ps2_layout(&textures);
        let pack_dir = slus.join("replacements").join(PS2_FOLDER);
        for rel in ["replacements/teams/a.png", "replacements/teams/stale.png"] {
            let path = layout.local_path(rel);
            fs::remove_file(&path).unwrap();
            remove_emptied_folders(&layout.root_for(rel), &path);
        }
        assert!(!pack_dir.join("teams").exists());
        assert!(pack_dir.is_dir(), "the pack folder itself must never be removed by a sync");
        let _ = fs::remove_dir_all(&textures);
    }

    #[test]
    fn pcsx2_target_scan_is_unchanged() {
        // The old target through the new layout reads exactly what the old scan read.
        let (textures, slus) = fixture("pcsx2-same");
        let mut old = HashMap::new();
        build_local_file_map_recursive(&slus, &slus, &mut old, &should_skip_path).unwrap();
        let new = build_local_file_map_in(&Layout::resolve(&textures, None).unwrap()).unwrap();
        assert_eq!(new, old);
        assert!(!new.is_empty());
        let _ = fs::remove_dir_all(&textures);
    }
}
