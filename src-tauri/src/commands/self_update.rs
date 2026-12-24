//! This downloader updates itself, as a step of a headless run (headless.rs): a launcher only
//! starts it and reads its answer.
//!
//! * **The step** ([`step`]): ask GitHub for the newest release of this downloader. When it is
//!   newer than this copy (and than any copy already taken), download this system's and game's
//!   archive (`linux-<game>.texturedownloader.zip`, `windows-<game>.texturedownloader.zip`), check
//!   it against GitHub's own sha256 (`digest`; a release without one is not taken), unpack it into
//!   `<local data>/<identifier>/self-update/<tag>/`, and record it in `current.json` there with
//!   the program's sha256 (on Windows also the whole program folder's). Then that copy does this
//!   run. Anything that goes wrong is said on a progress line and the run goes on with this copy.
//! * **The hop** ([`hop`]): a headless run first looks at `current.json`. When it names a copy
//!   newer than this one whose files still match what was recorded, that copy is started with the
//!   same command line and this one waits for it and exits with its code. A downloader the
//!   player opens with its window always runs the copy they installed.
//!
//! Off: the window's "Keep this downloader up to date by itself" setting, `--no-self-update`,
//! or `TEXTURES_DOWNLOADER_SELF_UPDATE=0`. Each stops both the step and the hop.
//!
//! The copy that was installed (by the player, or by a launcher that checks it before every
//! start) is never changed or moved, so whoever installed it can keep checking it; the newer
//! copies live in this downloader's own data folder.

use super::report::{event_line, print_line};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// This downloader's own repository on GitHub (its releases, not the texture pack's).
pub const OWN_REPOSITORY: &str = "maddendeluxe/maddendeluxe-textures-downloader-v2";
/// A release description to read instead of GitHub's (`http://127.0.0.1:<port>/latest.json`), for
/// a test origin. Its archive must then come from the same origin. Read only by test builds (the
/// cargo feature `test-origin`); a release build always asks GitHub.
pub const RELEASE_SOURCE_ENV: &str = "TEXTURES_DOWNLOADER_RELEASE_SOURCE";
/// On the command line: no self-update for this run (neither the step nor the hop).
pub const NO_SELF_UPDATE_FLAG: &str = "--no-self-update";
/// Set on a copy started by [`hop`] or [`step`], so it does not hop again. It still checks for a
/// newer release ([`step`]): a copy taken earlier must be able to take the next one.
pub const HOPPED_ENV: &str = "TEXTURES_DOWNLOADER_HOPPED";
/// Set to `0` to skip the step (the hop still happens).
pub const SELF_UPDATE_ENV: &str = "TEXTURES_DOWNLOADER_SELF_UPDATE";
const CURRENT_FILE: &str = "current.json";
/// The most an archive may be, and the most it may unpack to.
const ARCHIVE_MAX: u64 = 512 << 20;
const UNPACKED_MAX: u64 = 1 << 30;

/// The copy `current.json` names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Current {
    pub tag: String,
    /// The program, relative to the self-update folder, `/`-separated.
    pub program: String,
    pub program_sha256: String,
    /// Windows: the sha256 of the program's whole folder ([`tree_sha256`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    /// The system refused to start it (Windows Smart App Control blocks an unsigned program it
    /// does not know). It is not tried again, and its release is not downloaded again; a newer
    /// release is.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start_failed: bool,
}

/// Record that the copy `current.json` names could not be started.
fn mark_start_failed(dir: &Path) {
    if let Some(mut c) = read_current(dir) {
        c.start_failed = true;
        if let Ok(text) = serde_json::to_string_pretty(&c) {
            let tmp = dir.join(format!("{CURRENT_FILE}.tmp"));
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(CURRENT_FILE));
            }
        }
    }
}

/// The numbers of a version tag: `v2.0.8` -> [2, 0, 8]; `2.0.8-test` -> [2, 0, 8]. Empty when the
/// tag does not start with a number.
pub fn version_numbers(tag: &str) -> Vec<u64> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    let mut out = Vec::new();
    for part in t.split('.') {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            break;
        }
        out.push(digits.parse().unwrap_or(0));
        if digits.len() != part.len() {
            break;
        }
    }
    out
}

/// Whether `a` is a later version than `b`. A tag without a number is never later.
pub fn is_newer(a: &str, b: &str) -> bool {
    let (x, y) = (version_numbers(a), version_numbers(b));
    if x.is_empty() {
        return false;
    }
    let n = x.len().max(y.len());
    for i in 0..n {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

/// This system's archive for this game, or `None` where releases ship none.
pub fn asset_name() -> Option<String> {
    let system = if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(windows) {
        "windows"
    } else {
        return None;
    };
    Some(format!("{system}-{}.texturedownloader.zip", crate::config::GAME_ID))
}

/// `<local data>/<identifier>/self-update`.
pub fn folder() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join(crate::config::IDENTIFIER).join("self-update"))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

/// The sha256 of a folder: of the lines `<path>\t<sha256>\n`, one per file (paths relative,
/// `/`-separated, sorted). Any added, removed, renamed or changed file changes it; a link is refused.
pub fn tree_sha256(folder: &Path) -> Result<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
        for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let kind = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?.file_type();
            if kind.is_symlink() {
                return Err(format!("{} is a link", path.display()));
            }
            if kind.is_dir() {
                walk(base, &path, out)?;
            } else {
                let rel = path.strip_prefix(base).unwrap_or(&path);
                let name = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                out.push((name, path));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(folder, folder, &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    for (name, path) in &files {
        h.update(format!("{name}\t{}\n", sha256_file(path)?).as_bytes());
    }
    Ok(hex::encode(h.finalize()))
}

/// `current.json` in `dir`, when there is one that names a usable copy.
pub fn read_current(dir: &Path) -> Option<Current> {
    let c: Current = serde_json::from_str(&std::fs::read_to_string(dir.join(CURRENT_FILE)).ok()?).ok()?;
    let safe = !c.program.is_empty()
        && !c.program.starts_with('/')
        && !c.program.contains('\\')
        && !c.program.contains(':')
        && c.program.split('/').all(|p| !p.is_empty() && p != ".." && p != ".");
    safe.then_some(c)
}

/// The program `c` names, when its files still match what was recorded.
pub fn verified_program(dir: &Path, c: &Current) -> Result<PathBuf, String> {
    let program = c.program.split('/').fold(dir.to_path_buf(), |p, part| p.join(part));
    if sha256_file(&program)? != c.program_sha256 {
        return Err(format!("{} is not the file that was checked", program.display()));
    }
    if let Some(want) = &c.tree_sha256 {
        let parent = program.parent().ok_or("no folder")?;
        if tree_sha256(parent)? != *want {
            return Err(format!("{} is not the folder that was checked", parent.display()));
        }
    }
    Ok(program)
}

/// Start `program` with this process's command line (minus its own name), wait for it, and
/// return its exit code. Its environment is the desktop's, not this AppImage's, and its working
/// folder this one's, so a relative path on the command line means the same folder.
fn run_instead(program: &Path) -> Result<i32, String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(std::env::args_os().skip(1)).env(HOPPED_ENV, "1");
    #[cfg(target_os = "linux")]
    {
        let roots = super::open_external::bundle_roots();
        let _ = super::open_external::use_system_environment(&mut cmd, &roots);
    }
    let status = cmd.status().map_err(|e| format!("{} could not be started: {e}", program.display()))?;
    Ok(status.code().unwrap_or(1))
}

/// The test origin's release description, in a test build only.
fn release_source() -> Option<String> {
    if cfg!(any(test, feature = "test-origin")) {
        std::env::var(RELEASE_SOURCE_ENV).ok().filter(|s| !s.is_empty())
    } else {
        None
    }
}

/// Whether a run with these arguments may hand over to a newer copy: a headless run, without
/// `--no-self-update`. A downloader opened with its window runs the copy that was installed.
pub fn hop_allowed(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--headless") && !args.iter().skip(1).any(|a| a == NO_SELF_UPDATE_FLAG)
}

/// Whether the player turned self-update off in the window (the saved state's setting).
pub fn turned_off() -> bool {
    super::headless::state_path()
        .and_then(|p| super::state::read_state_file(&p).ok())
        .is_some_and(|s| s.self_update_disabled)
}

/// At start: the exit code of the newer copy that ran instead, or `None` to go on with this one.
/// Turned off in the window: always this copy.
pub fn hop() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    if !hop_allowed(&args) || std::env::var_os(HOPPED_ENV).is_some() || std::env::var(SELF_UPDATE_ENV).is_ok_and(|v| v == "0") || turned_off() {
        return None;
    }
    let dir = folder()?;
    let c = read_current(&dir)?;
    if !is_newer(&c.tag, env!("CARGO_PKG_VERSION")) || c.start_failed {
        return None;
    }
    // Said on a progress line (the hop happens only in a headless run); the run goes on with this copy.
    let program = match verified_program(&dir, &c) {
        Ok(p) => p,
        Err(e) => {
            say(&format!("Not using texture downloader {} ({e}); this copy ({}) does the work.", c.tag, env!("CARGO_PKG_VERSION")));
            return None;
        }
    };
    match run_instead(&program) {
        Ok(code) => Some(code),
        Err(e) => {
            mark_start_failed(&dir);
            say(&format!(
                "Texture downloader {} could not be started ({e}); this copy ({}) does the work, and {} is not tried again.",
                c.tag,
                env!("CARGO_PKG_VERSION"),
                c.tag
            ));
            None
        }
    }
}

/// A release, as GitHub describes it.
#[derive(Debug, Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Debug, Deserialize)]
struct AssetJson {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

/// The release's archive for this system: its tag, url, size and sha256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub tag: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

fn origin(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let end = rest.find('/').unwrap_or(rest.len());
    Some(&url[..url.len() - rest.len() + end])
}

/// Whether an archive url may be downloaded: GitHub's release downloads of this repository, or
/// (a test origin) the same loopback origin as the release description.
pub fn allowed_url(url: &str, source: Option<&str>) -> bool {
    match source {
        None => url.starts_with(&format!("https://github.com/{OWN_REPOSITORY}/releases/download/")),
        Some(s) => {
            let loopback = |u: &str| u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:");
            loopback(s) && origin(s).is_some() && origin(s) == origin(url)
        }
    }
}

/// The archive `body` (a release description) offers for `asset`, or why it offers none.
pub fn offer_in(body: &str, asset: &str, source: Option<&str>) -> Result<Offer, String> {
    let r: ReleaseJson = serde_json::from_str(body).map_err(|e| format!("the release description could not be read: {e}"))?;
    let a = r.assets.iter().find(|a| a.name == asset).ok_or_else(|| format!("release {} has no {asset}", r.tag_name))?;
    let sha = a
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| format!("release {} gives no sha256 for {asset}, so it is not taken", r.tag_name))?;
    if !allowed_url(&a.browser_download_url, source) {
        return Err(format!("release {} offers {asset} from an address this downloader does not take ({})", r.tag_name, a.browser_download_url));
    }
    if a.size > ARCHIVE_MAX {
        return Err(format!("release {}'s {asset} is larger than {} MB", r.tag_name, ARCHIVE_MAX >> 20));
    }
    Ok(Offer { tag: r.tag_name.clone(), url: a.browser_download_url.clone(), size: a.size, sha256: sha.to_ascii_lowercase() })
}

/// Unpack the program out of `archive` into `into` (made fresh). Linux: the one
/// `appimage/<name>.AppImage`. Windows: everything under `windows/` (or the whole archive when it
/// has no `windows/` folder) with exactly one `.exe` at its top. Plain relative names only, no
/// links, at most 1 GB. Returns the program.
pub fn unpack(archive: &Path, into: &Path, windows: bool) -> Result<PathBuf, String> {
    let file = std::fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("the archive could not be opened: {e}"))?;
    let foldered = zip.file_names().any(|n| n.starts_with("windows/"));
    let mut program: Option<PathBuf> = None;
    let mut total = 0u64;
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| format!("the archive could not be read: {e}"))?;
        let name = entry.name().to_string();
        if name.contains('\\') || name.contains(':') || name.starts_with('/') || entry.is_symlink() {
            return Err(format!("the archive holds an unsafe entry ({name:?})"));
        }
        let rel = if windows {
            if foldered {
                match name.strip_prefix("windows/") {
                    Some(r) => r.to_string(),
                    None => continue,
                }
            } else {
                name.clone()
            }
        } else {
            match name.strip_prefix("appimage/") {
                Some(r) if r.to_ascii_lowercase().ends_with(".appimage") && !r.contains('/') && !entry.is_dir() => r.to_string(),
                _ => continue,
            }
        };
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        if parts.iter().any(|p| *p == ".." || *p == ".") {
            return Err(format!("the archive holds an unsafe entry ({name:?})"));
        }
        if parts.is_empty() {
            continue;
        }
        let out = parts.iter().fold(into.to_path_buf(), |p, part| p.join(part));
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        let n = std::io::copy(&mut (&mut entry).take(UNPACKED_MAX - total + 1), &mut f).map_err(|e| format!("{}: {e}", out.display()))?;
        total += n;
        if total > UNPACKED_MAX {
            return Err("the archive unpacks to more than 1 GB".to_string());
        }
        f.sync_all().map_err(|e| format!("{}: {e}", out.display()))?;
        let is_program = if windows {
            parts.len() == 1 && parts[0].to_ascii_lowercase().ends_with(".exe")
        } else {
            true
        };
        if is_program {
            if program.is_some() {
                return Err("the archive holds more than one program".to_string());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", out.display()))?;
            }
            program = Some(out);
        }
    }
    program.ok_or_else(|| "the archive holds no program".to_string())
}

fn say(message: &str) {
    #[derive(Serialize, Clone)]
    struct Line<'a> {
        stage: &'a str,
        message: &'a str,
    }
    print_line(&event_line("self-update", &Line { stage: "self-update", message }));
    super::debug_log::log_line("self-update", message);
}

async fn download(url: &str, to: &Path, want_sha: &str) -> Result<(), String> {
    let client = reqwest::Client::new();
    let mut resp = client
        .get(url)
        .header("User-Agent", concat!("textures-downloader/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
        .map_err(|e| format!("the download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("the download was refused (HTTP {})", resp.status()));
    }
    let mut f = std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut h = Sha256::new();
    let mut total = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(|e| format!("the download failed: {e}"))? {
        total += chunk.len() as u64;
        if total > ARCHIVE_MAX {
            return Err(format!("the archive is larger than {} MB", ARCHIVE_MAX >> 20));
        }
        h.update(&chunk);
        f.write_all(&chunk).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    f.sync_all().map_err(|e| format!("{}: {e}", to.display()))?;
    let got = hex::encode(h.finalize());
    if got != want_sha {
        return Err(format!("the archive's sha256 is {got}, not the {want_sha} GitHub gives; it was not used"));
    }
    Ok(())
}

async fn fetch_offer() -> Result<Offer, String> {
    let asset = asset_name().ok_or("no release is made for this system")?;
    let source = release_source();
    let url = source.clone().unwrap_or_else(|| format!("https://api.github.com/repos/{OWN_REPOSITORY}/releases/latest"));
    let resp = reqwest::Client::new()
        .get(&url)
        .header("User-Agent", concat!("textures-downloader/", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("the newest release could not be asked for: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub answered HTTP {} for the newest release", resp.status()));
    }
    let body = resp.text().await.map_err(|e| e.to_string())?;
    offer_in(&body, &asset, source.as_deref())
}

/// Take `offer` into `dir`: download, check, unpack, record. Returns the new copy's program.
async fn take(dir: &Path, offer: &Offer) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let slug: String = offer.tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let archive = dir.join(format!(".download-{slug}.zip"));
    let staging = dir.join(format!(".staging-{slug}"));
    let _ = std::fs::remove_dir_all(&staging);
    let done = async {
        download(&offer.url, &archive, &offer.sha256).await?;
        let program = unpack(&archive, &staging, cfg!(windows))?;
        let rel_in_staging = program.strip_prefix(&staging).map_err(|e| e.to_string())?.to_path_buf();
        let target = dir.join(&slug);
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target).map_err(|e| format!("{}: {e}", target.display()))?;
        let program = target.join(&rel_in_staging);
        let rel = Path::new(&slug).join(&rel_in_staging);
        let current = Current {
            tag: offer.tag.clone(),
            program: rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
            program_sha256: sha256_file(&program)?,
            tree_sha256: if cfg!(windows) { Some(tree_sha256(program.parent().ok_or("no folder")?)?) } else { None },
            start_failed: false,
        };
        let tmp = dir.join(format!("{CURRENT_FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_string_pretty(&current).map_err(|e| e.to_string())?).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, dir.join(CURRENT_FILE)).map_err(|e| e.to_string())?;
        Ok::<PathBuf, String>(program)
    }
    .await;
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&staging);
    done
}

/// Copies older than the one `current.json` names (and not the one running): removed, best effort.
fn tidy(dir: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let running = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !path.is_dir() || name == keep || name.starts_with('.') {
            continue;
        }
        if running.as_ref().is_some_and(|r| path.canonicalize().map(|p| r.starts_with(p)).unwrap_or(false)) {
            continue;
        }
        let _ = std::fs::remove_dir_all(&path);
    }
}

/// Whether the step looks for a newer release: unless `TEXTURES_DOWNLOADER_SELF_UPDATE=0`
/// (`env_switch`) or `--no-self-update`. A copy started by the hop still looks, so a copy taken
/// earlier takes the next release too (the window's setting is read in [`step`]).
pub fn step_looks(args: &[String], env_switch: Option<&str>) -> bool {
    env_switch != Some("0") && !args.iter().skip(1).any(|a| a == NO_SELF_UPDATE_FLAG)
}

/// The step, in a headless run: `Some(exit code)` when a newer copy did the run, `None` to go on
/// with this copy (already the newest, or the update could not be taken: said on a line).
pub fn step(args: &[String]) -> Option<i32> {
    if std::env::var(SELF_UPDATE_ENV).is_ok_and(|v| v == "0") {
        return None;
    }
    if !step_looks(args, None) {
        say(&format!("Updating itself is turned off for this run ({NO_SELF_UPDATE_FLAG}); this copy ({}) does the work.", env!("CARGO_PKG_VERSION")));
        return None;
    }
    if turned_off() {
        say(&format!("Updating itself is turned off in the texture downloader's window; this copy ({}) does the work.", env!("CARGO_PKG_VERSION")));
        return None;
    }
    let dir = folder()?;
    let own = env!("CARGO_PKG_VERSION");
    let offer = match tauri::async_runtime::block_on(fetch_offer()) {
        Ok(o) => o,
        Err(e) => {
            say(&format!("Could not check for a newer texture downloader ({e}); this copy ({own}) does the work."));
            return None;
        }
    };
    // A recorded copy counts only while its files still match, so a damaged one is taken again.
    let have = read_current(&dir).filter(|c| is_newer(&c.tag, own) && verified_program(&dir, c).is_ok()).map(|c| c.tag);
    let best = have.as_deref().unwrap_or(own);
    if !is_newer(&offer.tag, best) {
        return None;
    }
    say(&format!("Taking texture downloader {} (this copy is {own})...", offer.tag));
    match tauri::async_runtime::block_on(take(&dir, &offer)) {
        Ok(program) => {
            let slug = program.strip_prefix(&dir).ok().and_then(|p| p.components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned());
            if let Some(keep) = slug {
                tidy(&dir, &keep);
            }
            say(&format!("Texture downloader {} checked against GitHub's sha256; it does this run.", offer.tag));
            match run_instead(&program) {
                Ok(code) => Some(code),
                Err(e) => {
                    mark_start_failed(&dir);
                    say(&format!("Texture downloader {} could not be started ({e}); this copy ({own}) does the work, and {} is not tried again.", offer.tag, offer.tag));
                    None
                }
            }
        }
        Err(e) => {
            say(&format!("Texture downloader {} could not be taken ({e}); this copy ({own}) does the work.", offer.tag));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_archive_and_folder_are_named_for_this_system_and_game() {
        let name = asset_name().expect("Linux and Windows have releases");
        let system = if cfg!(windows) { "windows" } else { "linux" };
        assert_eq!(name, format!("{system}-{}.texturedownloader.zip", crate::config::GAME_ID));
        let f = folder().expect("a local data folder");
        assert!(f.ends_with(std::path::Path::new(crate::config::IDENTIFIER).join("self-update")), "{}", f.display());
        assert_eq!(f.parent().unwrap().parent().unwrap(), dirs::data_local_dir().unwrap());
    }

    #[test]
    fn a_copy_taken_earlier_still_looks_for_the_next_release() {
        // Only the off switches stop the step. Being a copy the hop started does not: a v2.0.8 taken
        // earlier must still find v2.0.9 (if the copy the hop started skipped the step, no copy would
        // ever look again).
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let headless = a(&["x", "--headless", "sync", "--target", "penguinscreen2"]);
        assert!(step_looks(&headless, None));
        assert!(step_looks(&headless, Some("1")));
        assert!(!step_looks(&headless, Some("0")));
        assert!(!step_looks(&a(&["x", "--headless", "sync", "--no-self-update"]), None));
    }

    #[test]
    fn only_a_headless_run_without_the_flag_hands_over_to_a_newer_copy() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        assert!(hop_allowed(&a(&["x", "--headless", "sync", "--target", "penguinscreen2"])));
        assert!(!hop_allowed(&a(&["x"])), "the window runs the copy that was installed");
        assert!(!hop_allowed(&a(&["x", "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "main"])), "a launcher's window request too");
        assert!(!hop_allowed(&a(&["x", "--headless", "sync", "--no-self-update"])));
        assert!(!hop_allowed(&a(&["--headless"])), "the program's own name is not an argument");
    }

    #[test]
    fn self_update_is_on_unless_the_saved_state_turns_it_off() {
        // A state saved before the setting existed has no such field: on.
        let old: super::super::state::AppState = serde_json::from_str(r#"{"textures_path":null,"initial_setup_done":true,"last_sync_commit":null,"last_sync_timestamp":null,"github_token":null}"#).unwrap();
        assert!(!old.self_update_disabled);
        let off: super::super::state::AppState = serde_json::from_str(r#"{"initial_setup_done":true,"self_update_disabled":true}"#).unwrap();
        assert!(off.self_update_disabled);
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        assert_eq!(version_numbers("v2.0.8"), vec![2, 0, 8]);
        assert_eq!(version_numbers("2.0.8-test-6234deb"), vec![2, 0, 8]);
        assert_eq!(version_numbers("main"), Vec::<u64>::new());
        assert!(is_newer("v2.0.8", "2.0.7"));
        assert!(is_newer("v2.1", "2.0.9"));
        assert!(is_newer("v2.0.10", "2.0.9"), "numbers, not text");
        assert!(!is_newer("v2.0.7", "2.0.7"));
        assert!(!is_newer("v2.0.6", "2.0.7"));
        assert!(!is_newer("nightly", "2.0.7"), "a tag without a number is never taken");
    }

    fn release(url: &str, digest: Option<&str>) -> String {
        serde_json::json!({
            "tag_name": "v2.0.8",
            "assets": [{ "name": "linux-madden09.texturedownloader.zip", "size": 10, "digest": digest, "browser_download_url": url }],
        })
        .to_string()
    }

    #[test]
    fn an_offer_needs_github_s_sha256_and_this_repository_s_address() {
        let good = format!("https://github.com/{OWN_REPOSITORY}/releases/download/v2.0.8/linux-madden09.texturedownloader.zip");
        let sha = "a".repeat(64);
        let o = offer_in(&release(&good, Some(&format!("sha256:{sha}"))), "linux-madden09.texturedownloader.zip", None).unwrap();
        assert_eq!(o.tag, "v2.0.8");
        assert_eq!(o.sha256, sha);
        assert!(offer_in(&release(&good, None), "linux-madden09.texturedownloader.zip", None).is_err(), "no digest: not taken");
        assert!(offer_in(&release(&good, Some("sha256:12")), "linux-madden09.texturedownloader.zip", None).is_err());
        let elsewhere = "https://example.com/linux-madden09.texturedownloader.zip";
        assert!(offer_in(&release(elsewhere, Some(&format!("sha256:{sha}"))), "linux-madden09.texturedownloader.zip", None).is_err());
        assert!(offer_in(&release(&good, Some(&format!("sha256:{sha}"))), "windows-madden09.texturedownloader.zip", None).is_err(), "another system's archive");
    }

    #[test]
    fn a_test_origin_serves_only_its_own_archive_on_loopback() {
        assert!(allowed_url("http://127.0.0.1:8765/x.zip", Some("http://127.0.0.1:8765/latest.json")));
        assert!(!allowed_url("http://127.0.0.1:9999/x.zip", Some("http://127.0.0.1:8765/latest.json")));
        assert!(!allowed_url("http://example.com/x.zip", Some("http://example.com/latest.json")), "only loopback");
        assert!(!allowed_url("http://127.0.0.1:8765/x.zip", None));
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("selfupdate-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn zip_of(path: &Path, entries: &[(&str, &[u8])]) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        for (name, data) in entries {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn unpack_takes_the_appimage_or_the_windows_folder_and_refuses_unsafe_names() {
        let d = scratch("unpack");
        let a = d.join("linux.zip");
        zip_of(&a, &[("appimage/Downloader_2.0.8_amd64.AppImage", b"app"), ("deb/x.deb", b"deb")]);
        let p = unpack(&a, &d.join("l"), false).unwrap();
        assert_eq!(p.file_name().unwrap(), "Downloader_2.0.8_amd64.AppImage");
        assert_eq!(std::fs::read(&p).unwrap(), b"app");
        assert!(!d.join("l").join("x.deb").exists(), "only the AppImage");

        let w = d.join("windows.zip");
        zip_of(&w, &[("windows/Downloader.exe", b"exe"), ("windows/WebView2Loader.dll", b"dll"), ("windows/resources/git/git.exe", b"git")]);
        let p = unpack(&w, &d.join("w"), true).unwrap();
        assert_eq!(p.file_name().unwrap(), "Downloader.exe");
        assert!(d.join("w").join("resources").join("git").join("git.exe").exists());

        let bad = d.join("bad.zip");
        zip_of(&bad, &[("windows/../evil.exe", b"x")]);
        assert!(unpack(&bad, &d.join("b"), true).is_err());
        let two = d.join("two.zip");
        zip_of(&two, &[("windows/a.exe", b"a"), ("windows/b.exe", b"b")]);
        assert!(unpack(&two, &d.join("t"), true).is_err(), "one program only");
        let none = d.join("none.zip");
        zip_of(&none, &[("readme.txt", b"r")]);
        assert!(unpack(&none, &d.join("n"), false).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_recorded_copy_is_used_only_while_its_files_match() {
        let d = scratch("verify");
        std::fs::create_dir_all(d.join("v2.0.8")).unwrap();
        std::fs::write(d.join("v2.0.8").join("prog"), b"program").unwrap();
        let c = Current {
            tag: "v2.0.8".into(),
            program: "v2.0.8/prog".into(),
            program_sha256: sha256_file(&d.join("v2.0.8").join("prog")).unwrap(),
            tree_sha256: Some(tree_sha256(&d.join("v2.0.8")).unwrap()),
            start_failed: false,
        };
        std::fs::write(d.join(CURRENT_FILE), serde_json::to_string(&c).unwrap()).unwrap();
        let read = read_current(&d).unwrap();
        assert!(verified_program(&d, &read).is_ok());
        std::fs::write(d.join("v2.0.8").join("extra.dll"), b"planted").unwrap();
        assert!(verified_program(&d, &read).is_err(), "a file added to the folder: refused");
        std::fs::remove_file(d.join("v2.0.8").join("extra.dll")).unwrap();
        std::fs::write(d.join("v2.0.8").join("prog"), b"changed").unwrap();
        assert!(verified_program(&d, &read).is_err(), "a changed program: refused");
        // A copy the system would not start is kept as taken (its release is not downloaded again)
        // and says so.
        mark_start_failed(&d);
        let failed = read_current(&d).unwrap();
        assert!(failed.start_failed);
        assert_eq!(failed.tag, c.tag);
        let escape = Current { program: "../outside".into(), ..c };
        std::fs::write(d.join(CURRENT_FILE), serde_json::to_string(&escape).unwrap()).unwrap();
        assert!(read_current(&d).is_none(), "a path out of the folder is never read");
        let _ = std::fs::remove_dir_all(&d);
    }
}
