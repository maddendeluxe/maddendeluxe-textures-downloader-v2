//! The PenguinScreen2 install's download, file by file.
//!
//! The pack's files are listed through GitHub at one commit, then downloaded several at a
//! time into a hidden staging folder beside the place the pack folder will have, each one
//! checked against the git id the listing gives it. The staging folder has the shape of a
//! sparse checkout of the pack's game folder, so [`super::pack_target::place_pack`] takes it
//! as it takes git's.
//!
//! Why not git for this: a sparse clone needs the fetched objects and the checked-out files
//! side by side, in the textures folder, and then moves the result. When the pack's folder is
//! a link or a junction to another drive, that is the wrong drive to fill and a move the
//! system refuses. Staging where the pack will live needs the pack's own size there and
//! nothing else, and the last step is a rename on one drive.
//!
//! This engine installs plain files only. A pack that ships a link, a submodule, a git-lfs
//! file or a name it does not handle, and a listing or a download GitHub refuses, are answered
//! with [`FetchError::UseGit`]: the caller then installs with git, as before. A download that
//! loses its connection is answered with [`FetchError::Failed`]: git would not get through
//! either, and what is staged is kept for the next start.

use super::pack_target::REPLACEMENTS;
use crate::config::{REPO_NAME, REPO_OWNER, SPARSE_PATH};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// How many files are downloaded at once.
pub const PARALLEL: usize = 16;
/// How often one file is tried before the download gives up.
pub const ATTEMPTS: u32 = 4;
/// The staging folder is `<replacements>/<STAGING_PREFIX><base>`. The emulator loads only the
/// versioned pack folder it is told to, so a hidden folder there is never loaded.
pub const STAGING_PREFIX: &str = ".downloader-staging-";
/// Inside the staging folder: the files, in the shape of a sparse checkout.
const FILES_DIR: &str = "files";
/// Inside the staging folder: downloads that are not checked yet, named by git id.
const PARTS_DIR: &str = "parts";
/// Free space kept beyond the pack's own size.
const ROOM_MARGIN: u64 = 256 * 1024 * 1024;
const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/";
const USER_AGENT: &str = "NCAA-NEXT-Textures-Downloader";

/// Where the pack is read from.
#[derive(Clone, Debug)]
pub struct Source {
    /// `https://api.github.com/repos/<owner>/<repo>`
    pub api_base: String,
    /// `https://raw.githubusercontent.com/<owner>/<repo>`
    pub raw_base: String,
    /// The player's GitHub token, when they have set one for Sync.
    pub token: Option<String>,
    /// The wait before a second try of one file; later tries wait longer.
    pub retry_wait: Duration,
}

impl Source {
    pub fn github(token: Option<String>) -> Self {
        Source {
            api_base: format!("https://api.github.com/repos/{}/{}", REPO_OWNER, REPO_NAME),
            raw_base: format!("https://raw.githubusercontent.com/{}/{}", REPO_OWNER, REPO_NAME),
            token,
            retry_wait: Duration::from_secs(1),
        }
    }
}

/// Why the download did not finish.
#[derive(Debug, Clone, PartialEq)]
pub enum FetchError {
    /// Not a job for this engine, or GitHub refused it: install with git instead.
    UseGit(String),
    /// A failure the player has to see: no room, or a file that cannot be written.
    Failed(String),
}

/// One file of the pack, as the listing gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct PackFile {
    /// Relative to the pack's game folder, with forward slashes.
    pub path: String,
    pub size: u64,
    /// The git id of the file's bytes (40 hex digits, lower case).
    pub sha: String,
    /// The file is marked executable in the pack.
    pub exec: bool,
}

pub struct PackListing {
    pub commit: String,
    pub commit_date: String,
    pub files: Vec<PackFile>,
}

/// A finished download, ready for `place_pack`.
#[derive(Debug)]
pub struct Staged {
    /// The files, in the shape of a sparse checkout of the pack's game folder.
    pub checkout: PathBuf,
    /// The staging folder that holds `checkout`; removed after the install.
    pub staging: PathBuf,
    pub commit: String,
    pub commit_date: String,
}

/// What the download is doing, for the progress display.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Listing,
    Checking,
    Downloading { done_files: usize, total_files: usize, done_bytes: u64, total_bytes: u64 },
    Copying { files: usize },
}

pub type ProgressFn = Arc<dyn Fn(Step) + Send + Sync>;

// --- the listing -----------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone)]
pub(crate) struct TreeEntry {
    pub path: String,
    #[serde(default)]
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
    pub size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TreeReply {
    tree: Vec<TreeEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Debug, Deserialize)]
struct CommitReply {
    sha: String,
    commit: CommitBody,
}

#[derive(Debug, Deserialize)]
struct CommitBody {
    committer: CommitPerson,
    tree: CommitTree,
}

#[derive(Debug, Deserialize)]
struct CommitPerson {
    date: String,
}

#[derive(Debug, Deserialize)]
struct CommitTree {
    sha: String,
}

async fn get_json<T: DeserializeOwned>(client: &Client, source: &Source, url: &str, what: &str) -> Result<T, FetchError> {
    let mut request = client
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(60));
    if let Some(token) = &source.token {
        request = request.header("Authorization", format!("Bearer {}", token));
    }
    let reply = request
        .send()
        .await
        .map_err(|e| FetchError::UseGit(format!("{} could not be read from GitHub: {}", what, e)))?;
    if !reply.status().is_success() {
        return Err(FetchError::UseGit(format!("GitHub answered {} for {}", reply.status(), what)));
    }
    reply
        .json::<T>()
        .await
        .map_err(|e| FetchError::UseGit(format!("{} from GitHub could not be read: {}", what, e)))
}

/// Every file under the tree `tree`, with `prefix` before its path. A listing GitHub cut off
/// is read again folder by folder.
fn collect<'a>(
    client: &'a Client,
    source: &'a Source,
    tree: String,
    prefix: String,
    out: &'a mut Vec<TreeEntry>,
) -> Pin<Box<dyn Future<Output = Result<(), FetchError>> + Send + 'a>> {
    Box::pin(async move {
        let join = |name: &str| if prefix.is_empty() { name.to_string() } else { format!("{}/{}", prefix, name) };
        let all: TreeReply =
            get_json(client, source, &format!("{}/git/trees/{}?recursive=1", source.api_base, tree), "the pack's file list").await?;
        if !all.truncated {
            for mut entry in all.tree {
                if entry.kind != "tree" {
                    entry.path = join(&entry.path);
                    out.push(entry);
                }
            }
            return Ok(());
        }
        let level: TreeReply =
            get_json(client, source, &format!("{}/git/trees/{}", source.api_base, tree), "the pack's file list").await?;
        for mut entry in level.tree {
            let path = join(&entry.path);
            if entry.kind == "tree" {
                collect(client, source, entry.sha.clone(), path, out).await?;
            } else {
                entry.path = path;
                out.push(entry);
            }
        }
        Ok(())
    })
}

/// The pack's files at the commit `git_ref` (a release tag or a branch) points at.
pub async fn list_pack(client: &Client, source: &Source, git_ref: &str) -> Result<PackListing, FetchError> {
    let commit: CommitReply =
        get_json(client, source, &format!("{}/commits/{}", source.api_base, git_ref), "the pack's release").await?;
    let mut tree = commit.commit.tree.sha.clone();
    for part in SPARSE_PATH.split('/') {
        let level: TreeReply =
            get_json(client, source, &format!("{}/git/trees/{}", source.api_base, tree), "the pack's folder").await?;
        tree = level
            .tree
            .into_iter()
            .find(|e| e.path == part && e.kind == "tree")
            .map(|e| e.sha)
            .ok_or_else(|| FetchError::UseGit(format!("the release has no {} folder", SPARSE_PATH)))?;
    }
    let mut entries = Vec::new();
    collect(client, source, tree, String::new(), &mut entries).await?;
    Ok(PackListing { commit: commit.sha, commit_date: commit.commit.committer.date, files: check_listing(entries)? })
}

/// A path this engine writes as it is: plain names, no way out of the folder.
fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.contains(['\\', ':'])
                && !part.chars().any(|c| c.is_control())
                && !(cfg!(windows) && (part.contains(['<', '>', '"', '|', '?', '*']) || part.ends_with(['.', ' '])))
        })
}

/// The listing as files this engine installs, or the reason git has to.
pub(crate) fn check_listing(entries: Vec<TreeEntry>) -> Result<Vec<PackFile>, FetchError> {
    let mut files = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    for entry in entries {
        if entry.kind != "blob" || !(entry.mode == "100644" || entry.mode == "100755") {
            return Err(FetchError::UseGit(format!("the pack ships {} as a link or a submodule", entry.path)));
        }
        if !safe_path(&entry.path) {
            return Err(FetchError::UseGit(format!("the pack ships a file name this download does not handle: {:?}", entry.path)));
        }
        let sha = entry.sha.to_lowercase();
        let (Some(size), true) = (entry.size, sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit())) else {
            return Err(FetchError::UseGit(format!("the listing does not describe {}", entry.path)));
        };
        // Two names that differ only in letter case are one file on Windows and macOS.
        if !seen.insert(entry.path.to_lowercase()) {
            return Err(FetchError::UseGit(format!("the pack ships {} twice in different letter case", entry.path)));
        }
        files.push(PackFile { exec: entry.mode == "100755", path: entry.path, size, sha });
    }
    if files.is_empty() {
        return Err(FetchError::UseGit("the pack's folder lists no files".to_string()));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

// --- the staging folder ----------------------------------------------------------------

/// `root` plus a forward-slash path, one part at a time (a path Windows gives back for a
/// link's target does not take forward slashes).
fn under(root: &Path, relative: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in relative.split('/') {
        path.push(part);
    }
    path
}

/// The staging folder for `base`: inside `<slus>/replacements` with every link followed, so
/// it is on the drive the pack folder will be on.
pub fn staging_folder(slus: &Path, base: &str) -> Result<PathBuf, String> {
    let replacements = slus.join(REPLACEMENTS);
    fs::create_dir_all(&replacements).map_err(|e| format!("Failed to create {}: {}", replacements.display(), e))?;
    let real = fs::canonicalize(&replacements).map_err(|e| format!("Failed to read {}: {}", replacements.display(), e))?;
    Ok(real.join(format!("{}{}", STAGING_PREFIX, base)))
}

/// Remove what an unfinished download of `base` left. Nothing there is fine.
pub fn remove_staging(slus: &Path, base: &str) {
    let staging = slus.join(REPLACEMENTS).join(format!("{}{}", STAGING_PREFIX, base));
    if fs::symlink_metadata(&staging).is_ok() {
        if let Err(e) = fs::remove_dir_all(&staging) {
            super::debug_log::log_line("install", &format!("{} left in place: {}", staging.display(), e));
        }
    }
}

/// The git id of a file's bytes.
pub fn git_blob_id(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn git_blob_id_of(path: &Path, size: u64) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", size).as_bytes());
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// What is left to do after looking at what the staging folder already holds.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// One file for each content that is not staged anywhere yet.
    pub fetch: Vec<PackFile>,
    /// (the path that has the content, the file to make from it)
    pub copies: Vec<(String, PackFile)>,
    /// Bytes still to be written into the staging folder.
    pub to_write: u64,
}

/// Every file under `dir`, relative, with forward slashes.
fn staged_files(dir: &Path, prefix: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(String::from) else {
            // A name that is not text is not the pack's.
            remove_any(&entry.path())?;
            continue;
        };
        let relative = if prefix.is_empty() { name } else { format!("{}/{}", prefix, name) };
        if entry.file_type()?.is_dir() {
            staged_files(&entry.path(), &relative, out)?;
        } else {
            out.push(relative);
        }
    }
    Ok(())
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// Look at the staging folder: remove what the listing does not name, keep every file that
/// has its listed size and git id, and plan the rest.
pub(crate) fn plan(files: &[PackFile], files_dir: &Path) -> std::io::Result<Plan> {
    fs::create_dir_all(files_dir)?;
    let listed: HashMap<&str, &PackFile> = files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut found = Vec::new();
    staged_files(files_dir, "", &mut found)?;
    let mut present: HashSet<String> = HashSet::new();
    for relative in found {
        let path = under(files_dir, &relative);
        let keep = match listed.get(relative.as_str()) {
            Some(file) => {
                let meta = fs::symlink_metadata(&path)?;
                meta.is_file() && meta.len() == file.size && git_blob_id_of(&path, file.size)? == file.sha
            }
            None => false,
        };
        if keep {
            present.insert(relative);
        } else {
            remove_any(&path)?;
        }
    }
    // Which path holds each content: a staged one if there is one, else the first listed.
    let mut holder: HashMap<&str, &str> = HashMap::new();
    for file in files.iter().filter(|f| present.contains(&f.path)) {
        holder.entry(file.sha.as_str()).or_insert(file.path.as_str());
    }
    let mut plan = Plan::default();
    for file in files {
        if present.contains(&file.path) {
            continue;
        }
        plan.to_write += file.size;
        let from = holder.get(file.sha.as_str()).map(|path| path.to_string());
        match from {
            Some(from) => plan.copies.push((from, file.clone())),
            None => {
                holder.insert(file.sha.as_str(), file.path.as_str());
                plan.fetch.push(file.clone());
            }
        }
    }
    Ok(plan)
}

/// Refuse before anything is downloaded when the drive has no room for what is still to come.
pub(crate) fn check_room(staging: &Path, to_write: u64, free: std::io::Result<u64>) -> Result<(), FetchError> {
    let Ok(free) = free else {
        // The system would not say; the download finds out.
        return Ok(());
    };
    let needed = to_write.saturating_add(ROOM_MARGIN);
    if free < needed {
        let gb = |bytes: u64| format!("{:.1} GB", bytes as f64 / 1_000_000_000.0);
        return Err(FetchError::Failed(format!(
            "Not enough room for the texture pack on the drive that holds {}: {} is needed and {} is free. Nothing was downloaded.",
            staging.display(),
            gb(needed),
            gb(free)
        )));
    }
    Ok(())
}

// --- the download ----------------------------------------------------------------------

/// The address of one file at the commit, every part of the path encoded on its own.
fn raw_url(source: &Source, commit: &str, path: &str) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(&source.raw_base).map_err(|e| e.to_string())?;
    {
        let mut parts = url.path_segments_mut().map_err(|_| "the download address has no path".to_string())?;
        parts.pop_if_empty();
        parts.push(commit);
        for part in SPARSE_PATH.split('/').chain(path.split('/')) {
            parts.push(part);
        }
    }
    Ok(url)
}

enum Attempt {
    /// Worth another try. `refused`: the server answered and the answer was not the file (an
    /// error status, or other bytes); otherwise the connection failed.
    Again { why: String, refused: bool },
    /// No further try changes this.
    Stop(FetchError),
}

fn refused(why: String) -> Attempt {
    Attempt::Again { why, refused: true }
}

fn lost(why: String) -> Attempt {
    Attempt::Again { why, refused: false }
}

/// Download one file into `parts/<git id>`, check it, and move it to its place under `files`.
async fn fetch_once(client: &Client, source: &Source, commit: &str, staging: &Path, file: &PackFile) -> Result<(), Attempt> {
    let url = raw_url(source, commit, &file.path).map_err(|e| Attempt::Stop(FetchError::UseGit(e)))?;
    let mut request = client.get(url).header("User-Agent", USER_AGENT).timeout(Duration::from_secs(600));
    if let Some(token) = &source.token {
        request = request.header("Authorization", format!("Bearer {}", token));
    }
    let mut reply = request.send().await.map_err(|e| lost(e.to_string()))?;
    if !reply.status().is_success() {
        return Err(refused(format!("HTTP {}", reply.status())));
    }
    let part = staging.join(PARTS_DIR).join(&file.sha);
    let disk = |path: &Path, e: std::io::Error| Attempt::Stop(FetchError::Failed(format!("Failed to write {}: {}", path.display(), e)));
    let mut out = tokio::fs::File::create(&part).await.map_err(|e| disk(&part, e))?;
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", file.size).as_bytes());
    let mut got: u64 = 0;
    let mut head: Vec<u8> = Vec::new();
    loop {
        let chunk = match reply.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => {
                drop(out);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(lost(e.to_string()));
            }
        };
        got += chunk.len() as u64;
        if head.len() < LFS_POINTER.len() {
            let take = (LFS_POINTER.len() - head.len()).min(chunk.len());
            head.extend_from_slice(&chunk[..take]);
        }
        hasher.update(&chunk);
        out.write_all(&chunk).await.map_err(|e| disk(&part, e))?;
    }
    out.flush().await.map_err(|e| disk(&part, e))?;
    drop(out);
    if head.starts_with(LFS_POINTER) {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(Attempt::Stop(FetchError::UseGit(format!("the pack keeps {} in git-lfs", file.path))));
    }
    if got != file.size || hex::encode(hasher.finalize()) != file.sha {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(refused("the downloaded bytes are not the file the pack lists".to_string()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.exec {
            tokio::fs::set_permissions(&part, fs::Permissions::from_mode(0o755)).await.map_err(|e| disk(&part, e))?;
        }
    }
    let dest = under(&staging.join(FILES_DIR), &file.path);
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| disk(parent, e))?;
    }
    tokio::fs::rename(&part, &dest).await.map_err(|e| disk(&dest, e))
}

async fn fetch_one(client: Client, source: Source, commit: String, staging: PathBuf, file: PackFile) -> Result<PackFile, FetchError> {
    let mut last = (String::new(), false);
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(source.retry_wait * (attempt * attempt)).await;
        }
        match fetch_once(&client, &source, &commit, &staging, &file).await {
            Ok(()) => return Ok(file),
            Err(Attempt::Again { why, refused }) => last = (why, refused),
            Err(Attempt::Stop(e)) => return Err(e),
        }
    }
    let (why, refused) = last;
    if refused {
        Err(FetchError::UseGit(format!("{} could not be downloaded: {}", file.path, why)))
    } else {
        Err(FetchError::Failed(format!(
            "The download was interrupted at {} ({}). What is downloaded is kept: start the installation again to continue.",
            file.path, why
        )))
    }
}

/// Download every planned file, [`PARALLEL`] at a time. The first failure stops the rest.
/// `kept` (files, bytes): what an earlier, stopped download already staged. The counts include
/// it, so a download that continues goes on from where it stopped instead of from nothing.
async fn fetch_planned(
    client: &Client,
    source: &Source,
    commit: &str,
    staging: &Path,
    plan: &Plan,
    kept: (usize, u64),
    progress: &ProgressFn,
) -> Result<(), FetchError> {
    let total_files = kept.0 + plan.fetch.len();
    let total_bytes: u64 = kept.1 + plan.fetch.iter().map(|f| f.size).sum::<u64>();
    let limit = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let mut running = tokio::task::JoinSet::new();
    for file in plan.fetch.iter().cloned() {
        let (client, source, commit, staging, limit) = (client.clone(), source.clone(), commit.to_string(), staging.to_path_buf(), limit.clone());
        running.spawn(async move {
            let _turn = limit.acquire_owned().await.map_err(|e| FetchError::Failed(e.to_string()))?;
            fetch_one(client, source, commit, staging, file).await
        });
    }
    let (mut done_files, mut done_bytes) = kept;
    progress(Step::Downloading { done_files, total_files, done_bytes, total_bytes });
    while let Some(finished) = running.join_next().await {
        let file = match finished {
            Ok(Ok(file)) => file,
            Ok(Err(e)) => {
                running.abort_all();
                return Err(e);
            }
            Err(e) => {
                running.abort_all();
                return Err(FetchError::Failed(format!("The download stopped: {}", e)));
            }
        };
        done_files += 1;
        done_bytes += file.size;
        progress(Step::Downloading { done_files, total_files, done_bytes, total_bytes });
    }
    Ok(())
}

/// A file the pack ships more than once is downloaded once and copied for the others.
fn copy_repeats(files_dir: &Path, copies: &[(String, PackFile)]) -> Result<(), FetchError> {
    for (from, file) in copies {
        let dest = under(files_dir, &file.path);
        let write = |e: std::io::Error| FetchError::Failed(format!("Failed to write {}: {}", dest.display(), e));
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(write)?;
        }
        fs::copy(under(files_dir, from), &dest).map_err(write)?;
    }
    Ok(())
}

/// Download the pack at `git_ref` into the staging folder for `base` under `slus`. What an
/// earlier, unfinished download left there is checked and kept. `free` answers how much room
/// the drive of a folder has.
pub async fn download_pack(
    source: &Source,
    git_ref: &str,
    slus: &Path,
    base: &str,
    free: &(dyn Fn(&Path) -> std::io::Result<u64> + Send + Sync),
    progress: ProgressFn,
) -> Result<Staged, FetchError> {
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| FetchError::UseGit(e.to_string()))?;
    progress(Step::Listing);
    let listing = list_pack(&client, source, git_ref).await?;

    let staging = staging_folder(slus, base).map_err(FetchError::Failed)?;
    let files_dir = staging.join(FILES_DIR);
    let parts_dir = staging.join(PARTS_DIR);
    let disk = |path: &Path, e: std::io::Error| FetchError::Failed(format!("Failed to write {}: {}", path.display(), e));
    remove_any(&parts_dir).map_err(|e| disk(&parts_dir, e))?;
    fs::create_dir_all(&parts_dir).map_err(|e| disk(&parts_dir, e))?;

    progress(Step::Checking);
    let (files, dir) = (listing.files.clone(), files_dir.clone());
    let plan = tokio::task::spawn_blocking(move || plan(&files, &dir))
        .await
        .map_err(|e| FetchError::Failed(e.to_string()))?
        .map_err(|e| disk(&files_dir, e))?;
    check_room(&staging, plan.to_write, free(&staging))?;

    // What is staged already: every listed file the plan neither fetches nor copies.
    let all_bytes: u64 = listing.files.iter().map(|f| f.size).sum();
    let fetch_bytes: u64 = plan.fetch.iter().map(|f| f.size).sum();
    let copy_bytes: u64 = plan.copies.iter().map(|(_, f)| f.size).sum();
    let kept = (
        listing.files.len().saturating_sub(plan.fetch.len() + plan.copies.len()),
        all_bytes.saturating_sub(fetch_bytes + copy_bytes),
    );
    fetch_planned(&client, source, &listing.commit, &staging, &plan, kept, &progress).await?;

    if !plan.copies.is_empty() {
        progress(Step::Copying { files: plan.copies.len() });
        let (dir, copies) = (files_dir.clone(), plan.copies.clone());
        tokio::task::spawn_blocking(move || copy_repeats(&dir, &copies))
            .await
            .map_err(|e| FetchError::Failed(e.to_string()))??;
    }
    // Every listed file is there with its size before the folder is handed on.
    for file in &listing.files {
        let path = under(&files_dir, &file.path);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() == file.size => {}
            _ => return Err(FetchError::Failed(format!("{} is missing from the download", path.display()))),
        }
    }
    let _ = fs::remove_dir_all(&parts_dir);
    Ok(Staged { checkout: files_dir, staging, commit: listing.commit, commit_date: listing.commit_date })
}

#[cfg(test)]
#[path = "pack_fetch_tests.rs"]
mod tests;
