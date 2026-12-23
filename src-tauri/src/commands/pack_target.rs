//! The PenguinScreen2 install target: the pack's `replacements/` contents installed
//! straight into the emulator's texture folder as ONE named, versioned pack folder.
//!
//! The PCSX2 target puts the repository's whole game folder at `<dir>/<SLUS>/`. This
//! target instead writes
//!
//! ```text
//! <dir>/<SLUS>/replacements/<base>--v<version>/   the pack's replacements/ contents (the textures)
//! <dir>/<SLUS>/<base>/                            everything else the pack ships: MODS/, alternates/,
//!                                                 the JSGME files, the memory card folder, and
//!                                                 .pack-install.json (what is installed), and
//!                                                 .pack-mods-manifest.json (each file the
//!                                                 install put in this side folder: size,
//!                                                 sha256), and
//!                                                 .pack-folder-manifest.json (each file the
//!                                                 install put in the pack folder: size, sha256)
//! <dir>/<SLUS>/replacements/.<base>.lock          held while an install or a sync runs
//! ```
//!
//! A sync never changes MODS/ and never rewrites the mods manifest; it rewrites the install
//! record, so after a sync to another commit the two name different commits and a launcher
//! that checks them treats every file in the side folder as the player's.
//!
//! PenguinScreen2 loads a pack folder whose name matches
//! `^[a-z0-9]+(?:-[a-z0-9]+)*--v[0-9][0-9a-z.\-]*$`; a profile names the pack by its base.
//! Keeping MODS/ and alternates/ out of `replacements/` keeps them out of the emulator's
//! texture scan. `<version>` comes from the installed release tag (`v0.6.1-beta` ->
//! `0.6.1-beta`) or, for `main` and a tag that is not a version number, from the commit
//! (`20261002-5cbfe8f-main`). After a sync changes the version the folder is renamed in one
//! step, so there is only ever one folder per base.
//!
//! The lock file is shared with any program that changes the pack folder (a launcher
//! applying mods, for example): whoever creates it first (create-new, so only one can) holds
//! it, writes `{"holder": "<name>", "pid": <pid>}` into it, and removes it when done. The
//! downloader never starts while someone else holds it. A lock whose holder process is gone
//! (checked on Linux and Windows) is taken over.

use crate::config::{REPO_NAME, SLUS_FOLDER};
use chrono::Local;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The folder inside the game's texture folder that holds the textures.
pub const REPLACEMENTS: &str = "replacements";
/// Written in `<SLUS>/<base>/`: what is installed there.
pub const MARKER_FILE: &str = ".pack-install.json";
/// Written in `<SLUS>/<base>/` after an install: every file the install put in that side
/// folder (`MODS/`, `alternates/`, the memory card folder, the JSGME files), with its size and
/// sha256, so a launcher can later tell the pack's own files from the player's (a file still
/// listed and unchanged is the pack's; anything else is the player's).
pub const MODS_MANIFEST_FILE: &str = ".pack-mods-manifest.json";
/// v2 lists the whole side folder. v1 (downloaders before 2026-12-09) listed `MODS/` only, so
/// a launcher reading a v1 record treats everything outside `MODS/` as the player's. A new
/// version, not v1 with wider paths: a v1 reader refuses a path outside `MODS/`, and a reader
/// must be able to tell which folders a record covers.
pub const MODS_MANIFEST_SCHEMA: &str = "mdl.ps2.pack-mods-manifest.v2";
/// Written in `<SLUS>/<base>/` after an install, beside the mods manifest: every file the install
/// put in the pack folder `replacements/<base>--v<version>/` (path relative to the pack folder,
/// size, sha256), so a launcher pruning the pack can tell the team's files there, still
/// unchanged, from a file the player dropped in or edited (anything else). A separate record, not
/// a v3 of the mods manifest: a launcher that reads v2 keeps reading it as before, and one that
/// finds no pack-folder record keeps the whole pack folder. Like the mods manifest, a sync never
/// rewrites it, so after a sync to another commit or version it no longer matches the install
/// record and a launcher keeps the whole pack folder.
pub const PACK_FOLDER_MANIFEST_FILE: &str = ".pack-folder-manifest.json";
pub const PACK_FOLDER_MANIFEST_SCHEMA: &str = "mdl.ps2.pack-folder-manifest.v1";
/// The JSGME mods folder in `<SLUS>/<base>/`.
pub const MODS_DIR: &str = "MODS";
/// Who writes the lock file from this app.
const LOCK_HOLDER: &str = "textures-downloader";

const FOLDER_RULE: &str = r"^[a-z0-9]+(?:-[a-z0-9]+)*--v[0-9][0-9a-z.\-]*$";
const BASE_RULE: &str = r"^[a-z0-9]+(?:-[a-z0-9]+)*$";
/// Names a base may not take: they already mean something in the game's texture folder.
const RESERVED_BASES: &[&str] = &["replacements", "dumps"];

/// Which pack to install or sync in the PenguinScreen2 target.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PackTarget {
    /// The pack's base name; the folder is `<base>--v<version>`.
    pub base: String,
    /// A release tag of the pack repository, a branch (`main`), or a commit.
    pub git_ref: String,
}

/// What is installed for one base (`<SLUS>/<base>/.pack-install.json`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PackMarker {
    pub base: String,
    pub git_ref: String,
    /// The commit the folder's files were installed or last synced from.
    pub commit: String,
    pub version: String,
    pub folder: String,
}

fn rule(re: &str) -> Regex {
    Regex::new(re).expect("valid regex")
}

/// Lower case; anything but a letter, digit or dot becomes '-'; runs of '-' collapse;
/// no '-' or '.' at either end.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(|c| c.to_lowercase()) {
        let c = if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches(|c| c == '-' || c == '.').to_string()
}

/// The base used when none is given: the pack repository's name.
pub fn default_base() -> String {
    slug(REPO_NAME).replace('.', "-")
}

/// Whether a ref is a commit id (7 to 40 hex digits) rather than a tag or a branch. A launcher
/// may ask for the commit a game version's textures went in at, since a release tag can be cut
/// before its textures are pushed.
pub fn is_commit_ref(git_ref: &str) -> bool {
    (7..=40).contains(&git_ref.len()) && git_ref.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The base for a release tag: the repository's base and the tag's version number with its
/// dots as dashes (`v0.6.1-beta` and `v0.6.1-beta-alphafix` -> `madden09deluxe-0-6-1`), the name
/// a PenguinScreen2 profile asks for. None for `main`, for a commit, and for a tag that is not a
/// version number: which game version that pack is for cannot be read from its name.
pub fn base_for_ref(git_ref: &str) -> Option<String> {
    if is_commit_ref(git_ref) {
        return None;
    }
    let name = git_ref.strip_prefix('v').or_else(|| git_ref.strip_prefix('V')).unwrap_or(git_ref);
    let number = rule(r"^[0-9]+(?:\.[0-9]+)*").find(name)?.as_str();
    Some(format!("{}-{}", default_base(), number.replace('.', "-")))
}

/// Said when no base is given and none can be read from the ref.
pub fn no_base_for_ref(git_ref: &str) -> String {
    format!(
        "'{}' is not a version number, so the texture pack's name cannot be read from it: give --pack-base (the name the \
         game's profile asks for, such as {}-0-6-1) or a release tag such as v0.6.1-beta",
        git_ref,
        default_base()
    )
}

pub fn validate_base(base: &str) -> Result<(), String> {
    if !rule(BASE_RULE).is_match(base) || RESERVED_BASES.contains(&base) {
        return Err(format!(
            "'{}' cannot name a texture pack: use lower-case letters and digits, separated by single dashes",
            base
        ));
    }
    Ok(())
}

/// The version part of the pack folder's name for a ref at a commit.
pub fn pack_version(git_ref: &str, commit_sha: &str, commit_date: &str) -> String {
    let commit = is_commit_ref(git_ref);
    let name = git_ref.strip_prefix('v').or_else(|| git_ref.strip_prefix('V')).unwrap_or(git_ref);
    let named = slug(name);
    if !commit && named.starts_with(|c: char| c.is_ascii_digit()) {
        return named;
    }
    // A branch, a commit, or a tag that is not a version number: the commit's date and short id
    // (a commit adds nothing after them: its id is already there).
    let date: String = commit_date.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    let date = if date.len() == 8 { date } else { "0".to_string() };
    let short: String = commit_sha.to_lowercase().chars().filter(|c| c.is_ascii_hexdigit()).take(7).collect();
    let mut version = format!("{}-{}", date, short);
    let tail = if commit { String::new() } else { slug(git_ref) };
    if !tail.is_empty() {
        version.push('-');
        version.push_str(&tail);
    }
    version
}

/// `<base>--v<version>`, checked against the emulator's folder rule.
pub fn pack_folder_name(base: &str, version: &str) -> Result<String, String> {
    validate_base(base)?;
    let folder = format!("{}--v{}", base, version);
    if !rule(FOLDER_RULE).is_match(&folder) {
        return Err(format!("'{}' is not a folder name the emulator accepts", folder));
    }
    Ok(folder)
}

/// The pack folders for `base` in a `replacements/` folder, sorted.
pub fn find_pack_folders(replacements: &Path, base: &str) -> Vec<String> {
    let prefix = format!("{}--v", base);
    let folder_rule = rule(FOLDER_RULE);
    let mut found: Vec<String> = match fs::read_dir(replacements) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .filter(|name| name.starts_with(&prefix) && folder_rule.is_match(name))
            .collect(),
        Err(_) => Vec::new(),
    };
    found.sort();
    found
}

/// Where the files of an install live on disk.
#[derive(Debug, Clone)]
pub enum Layout {
    /// The PCSX2 target: the repository's game folder is `<dir>/<SLUS>/`.
    Slus { slus: PathBuf },
    /// The PenguinScreen2 target.
    Pack { slus: PathBuf, base: String, folder: String },
}

impl Layout {
    /// The layout for an install: `pack` None is the PCSX2 target. For the PenguinScreen2
    /// target exactly one `<base>--v*` folder must exist.
    pub fn resolve(textures_dir: &Path, pack: Option<&PackTarget>) -> Result<Layout, String> {
        let slus = textures_dir.join(SLUS_FOLDER);
        let pack = match pack {
            None => return Ok(Layout::Slus { slus }),
            Some(p) => p,
        };
        validate_base(&pack.base)?;
        let found = find_pack_folders(&slus.join(REPLACEMENTS), &pack.base);
        match found.len() {
            1 => Ok(Layout::Pack { slus, base: pack.base.clone(), folder: found[0].clone() }),
            0 => Err(format!(
                "No texture pack folder {}--v... found in {}",
                pack.base,
                slus.join(REPLACEMENTS).display()
            )),
            _ => Err(format!(
                "More than one texture pack folder for {} in {}: {}. Keep one.",
                pack.base,
                slus.join(REPLACEMENTS).display(),
                found.join(", ")
            )),
        }
    }

    pub fn slus(&self) -> &Path {
        match self {
            Layout::Slus { slus } | Layout::Pack { slus, .. } => slus,
        }
    }

    pub fn pack_folder(&self) -> Option<PathBuf> {
        match self {
            Layout::Slus { .. } => None,
            Layout::Pack { slus, folder, .. } => Some(slus.join(REPLACEMENTS).join(folder)),
        }
    }

    /// Whether a sync keeps the pack's `MODS/` current: the PenguinScreen2 target, where the launcher
    /// only reads `<base>/MODS/` (a turned-on mod is copied into the pack folder). The PCSX2 target
    /// leaves `MODS/` to JSGME.
    pub fn syncs_mods(&self) -> bool {
        matches!(self, Layout::Pack { .. })
    }

    /// Where the pack's other files live (MODS/, alternates/, JSGME).
    pub fn extras(&self) -> PathBuf {
        match self {
            Layout::Slus { slus } => slus.clone(),
            Layout::Pack { slus, base, .. } => slus.join(base),
        }
    }

    /// The local path of a file at `rel` in the repository's game folder.
    pub fn local_path(&self, rel: &str) -> PathBuf {
        self.root_for(rel).join(self.rel_in_root(rel))
    }

    /// The folder `rel` lives under; a sync never removes this folder itself.
    pub fn root_for(&self, rel: &str) -> PathBuf {
        match self {
            Layout::Slus { slus } => slus.clone(),
            Layout::Pack { .. } => {
                if rel.starts_with("replacements/") {
                    self.pack_folder().expect("pack layout")
                } else {
                    self.extras()
                }
            }
        }
    }

    fn rel_in_root<'a>(&self, rel: &'a str) -> &'a str {
        match self {
            Layout::Slus { .. } => rel,
            Layout::Pack { .. } => rel.strip_prefix("replacements/").unwrap_or(rel),
        }
    }

    /// The folders a local scan reads: (folder, prefix that turns a path found there into
    /// a repository path, a top-level folder there that is not part of this root).
    pub fn scan_roots(&self) -> Vec<(PathBuf, &'static str, Option<&'static str>)> {
        match self {
            Layout::Slus { slus } => vec![(slus.clone(), "", None)],
            Layout::Pack { .. } => vec![
                (self.pack_folder().expect("pack layout"), "replacements/", None),
                (self.extras(), "", Some(REPLACEMENTS)),
            ],
        }
    }
}

/// Names in `<SLUS>/<base>/` that only this app writes: the install record, the mods manifest
/// and their temporary files.
pub const RECORD_PREFIX: &str = ".pack-";

/// Move a sparse checkout of the pack's game folder (`checkout`) into the PenguinScreen2
/// layout under `slus`: `replacements/` becomes `slus/replacements/<folder>`, everything else
/// goes to `slus/<base>/`, and the marker and the mods manifest are written. Returns the pack
/// folder.
///
/// A checkout whose game folder holds anything named `.pack-*` in any letter case (a file or a
/// folder) is refused before anything moves: those names are this app's own records, and a
/// launcher trusts them to say which mod files the install placed. So is one whose `MODS` is a
/// link (git checks links out): the manifest would list what it points at. If a move, the marker or the manifest fails,
/// every entry this install moved is moved back into the checkout (or, if it cannot be, deleted:
/// it came from the fresh checkout) and the side folder this install created is removed, so no
/// side folder is ever left without its records.
pub fn place_pack(checkout: &Path, slus: &Path, base: &str, folder: &str, marker: &PackMarker) -> Result<PathBuf, String> {
    validate_base(base)?;
    let shipped = fs::read_dir(checkout).map_err(|e| format!("Failed to read the download: {}", e))?;
    for entry in shipped.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        // In any case: on a case-folding volume `.PACK-INSTALL.JSON` is the record itself.
        if is_record_name(&name) {
            return Err(format!(
                "The texture pack ships {}, a name only the downloader writes; it is not installed",
                name
            ));
        }
        if name.eq_ignore_ascii_case(MODS_DIR) && entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            return Err(format!(
                "The texture pack ships its {} folder as a link, which could point at files that are not the pack's; it is not installed",
                name
            ));
        }
    }
    let replacements = slus.join(REPLACEMENTS);
    let existing = find_pack_folders(&replacements, base);
    if !existing.is_empty() {
        return Err(format!(
            "A texture pack folder for {} is already installed ({}); back it up or delete it first",
            base,
            existing.join(", ")
        ));
    }
    let extras = slus.join(base);
    if extras.exists() {
        return Err(format!("{} already exists; back it up or delete it first", extras.display()));
    }
    let source = checkout.join(REPLACEMENTS);
    if !source.is_dir() {
        return Err(format!("The texture pack has no {} folder", REPLACEMENTS));
    }
    let dest = replacements.join(folder);
    if dest.exists() {
        return Err(format!("{} already exists", dest.display()));
    }
    // The pack folder's record is built from the download itself, before anything moves
    // (2026-12-10, the blind check's finding 1): a file put in the pack folder while the install
    // runs is never in it, so a launcher never deletes it as the team's.
    let pack_record = pack_folder_manifest(&source, marker)?;
    fs::create_dir_all(&replacements).map_err(|e| format!("Failed to create {}: {}", replacements.display(), e))?;
    move_entry(&source, &dest).map_err(|e| format!("Failed to move the textures into {}: {}", dest.display(), e))?;
    // (where it is now, where it came from), for the undo.
    let mut placed: Vec<(PathBuf, PathBuf)> = vec![(dest.clone(), source.clone())];
    let result = place_extras(checkout, &extras, &mut placed).and_then(|()| {
        write_marker(slus, marker)?;
        write_mods_manifest(slus, marker)?;
        write_pack_folder_manifest(slus, marker, &pack_record)
    });
    if let Err(e) = result {
        undo_place(&extras, &placed);
        return Err(e);
    }
    Ok(dest)
}

fn place_extras(checkout: &Path, extras: &Path, placed: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
    fs::create_dir_all(extras).map_err(|e| format!("Failed to create {}: {}", extras.display(), e))?;
    let entries = fs::read_dir(checkout).map_err(|e| format!("Failed to read the download: {}", e))?;
    for entry in entries.filter_map(|e| e.ok()) {
        // What a copy to another drive could not remove of its source stays in the download.
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && name.ends_with(LEFTOVER_SUFFIX) {
            continue;
        }
        let to = extras.join(entry.file_name());
        move_entry(&entry.path(), &to).map_err(|e| format!("Failed to move {}: {}", to.display(), e))?;
        placed.push((to, entry.path()));
    }
    Ok(())
}

/// Undo a failed install: every placed entry back where it came from in the checkout, or
/// deleted if that fails (it came from the fresh checkout); then this app's records and the
/// side folder this install created, if that leaves it empty.
fn undo_place(extras: &Path, placed: &[(PathBuf, PathBuf)]) {
    for (now, from) in placed.iter().rev() {
        if move_entry(now, from).is_err() {
            let kind = fs::symlink_metadata(now).map(|m| m.is_dir()).unwrap_or(false);
            let gone = if kind { fs::remove_dir_all(now) } else { fs::remove_file(now) };
            if let Err(e) = gone {
                super::debug_log::log_line("install", &format!("undo: could not remove {}: {}", now.display(), e));
            }
        }
    }
    for name in [MARKER_FILE, MODS_MANIFEST_FILE, PACK_FOLDER_MANIFEST_FILE] {
        let _ = fs::remove_file(extras.join(name));
        let _ = fs::remove_file(extras.join(format!("{}.tmp", name)));
    }
    if let Err(e) = fs::remove_dir(extras) {
        super::debug_log::log_line("install", &format!("undo: {} left in place: {}", extras.display(), e));
    }
}

// --- moving across drives -------------------------------------------------------------

/// The end of the hidden name a copy to another drive has until it is checked.
pub const COPY_SUFFIX: &str = ".downloader-copy";
/// The end of the hidden name a source gets when it was copied but could not be removed.
pub const LEFTOVER_SUFFIX: &str = ".downloader-leftover";

/// Whether the system refused a rename because the two paths are on different drives
/// (error 18 on Linux and macOS, 17 on Windows).
fn crosses_drives(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
}

/// Move a file or a folder: a rename where the system allows one. Where it refuses because
/// `to` is on another drive (the pack folder is a link or a junction to one), the entry is
/// copied beside `to` under a hidden name, every file's size is checked, the copy is put in
/// place by a rename on that drive, and the source is removed. If the copy or its check
/// fails, the partial copy is removed and the source is left as it was. Once the copy is in
/// place the move has succeeded: a source that then cannot be removed is given a hidden name,
/// so that nothing takes it for the entry, and logged.
pub fn move_entry(from: &Path, to: &Path) -> std::io::Result<()> {
    move_entry_with(&|a, b| fs::rename(a, b), from, to)
}

/// [`move_entry`] with its first rename handed in, so a test can answer "another drive".
pub(crate) fn move_entry_with(
    rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
    from: &Path,
    to: &Path,
) -> std::io::Result<()> {
    match rename(from, to) {
        Err(e) if crosses_drives(&e) => copy_across(from, to),
        other => other,
    }
}

fn copy_across(from: &Path, to: &Path) -> std::io::Result<()> {
    let failed = |m: String| std::io::Error::new(std::io::ErrorKind::Other, m);
    let (Some(parent), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(failed(format!("{} has no folder to copy into", to.display())));
    };
    let staged = parent.join(format!(".{}{}", name.to_string_lossy(), COPY_SUFFIX));
    // An earlier copy that never finished.
    remove_entry(&staged)?;
    if let Err(e) = copy_tree(from, &staged).and_then(|()| same_sizes(from, &staged)) {
        let _ = remove_entry(&staged);
        return Err(failed(format!(
            "{} and {} are on different drives, and the copy between them failed: {}",
            from.display(),
            parent.display(),
            e
        )));
    }
    if let Err(e) = fs::rename(&staged, to) {
        let _ = remove_entry(&staged);
        return Err(e);
    }
    if let Err(e) = remove_entry(from) {
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let hidden = from.with_file_name(format!(".{}{}", name, LEFTOVER_SUFFIX));
        let set_aside = if fs::rename(from, &hidden).is_ok() { format!("; it is now {}", hidden.display()) } else { String::new() };
        super::debug_log::log_line(
            "install",
            &format!("moved to {}, but the source {} could not be removed ({}){}", to.display(), from.display(), e, set_aside),
        );
    }
    Ok(())
}

/// Remove a file, a link or a folder with everything in it; nothing there is not an error.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if meta.is_file() {
        fs::copy(from, to).map(|_| ())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("{} is a link, which is not copied to another drive", from.display()),
        ))
    }
}

/// Every file under `from` is under `copy` with the same size.
fn same_sizes(from: &Path, copy: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            same_sizes(&entry.path(), &copy.join(entry.file_name()))?;
        }
        return Ok(());
    }
    let copied = fs::symlink_metadata(copy)?;
    if !copied.is_file() || copied.len() != meta.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("{} is not complete in the copy", from.display()),
        ));
    }
    Ok(())
}

/// One file the install put in the side folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModsManifestFile {
    /// Relative to `<SLUS>/<base>/`, '/'-separated (`MODS/...`, `alternates/...`, `09JSGME.exe`).
    pub path: String,
    pub size: u64,
    /// Lower-case hex.
    pub sha256: String,
}

/// `<SLUS>/<base>/.pack-mods-manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModsManifest {
    pub schema: String,
    pub base: String,
    /// The install's commit and version, as in `.pack-install.json` at install time.
    pub commit: String,
    pub version: String,
    /// Sorted by path.
    pub files: Vec<ModsManifestFile>,
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path).map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let size = std::io::copy(&mut file, &mut hasher).map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
    Ok((size, hex::encode(hasher.finalize())))
}

/// Whether a name at the top of the side folder is one of this app's own records (or their
/// temporary files), in any letter case: never listed.
fn is_record_name(name: &str) -> bool {
    name.get(..RECORD_PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(RECORD_PREFIX))
}

/// Every regular file in `<SLUS>/<base>/` as it is on disk now, except this app's own `.pack-*`
/// records at its top. A link anywhere in it is never followed or listed, and a name that is
/// not text is not listed (a launcher then keeps it as the player's). `MODS` itself must be a
/// real folder (or absent): if it is a link, or anything else, this fails, so an install with
/// it is undone and no record lists what it points at.
pub fn mods_manifest(slus: &Path, marker: &PackMarker) -> Result<ModsManifest, String> {
    let side = slus.join(&marker.base);
    let mods = side.join(MODS_DIR);
    match fs::symlink_metadata(&mods) {
        Ok(m) if m.is_dir() => {}
        Ok(m) if m.file_type().is_symlink() => {
            return Err(format!("{} is a link, so the downloader does not record what is in it", mods.display()))
        }
        Ok(_) => return Err(format!("{} is not a folder", mods.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Failed to read {}: {}", mods.display(), e)),
    }
    match fs::symlink_metadata(&side) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(format!("{} is not a folder", side.display())),
        Err(e) => return Err(format!("Failed to read {}: {}", side.display(), e)),
    }
    let mut files = Vec::new();
    // (folder, its path relative to the side folder: "" for the side folder itself)
    let mut stack = vec![(side.clone(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
            let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
            if prefix.is_empty() && is_record_name(&name) {
                continue;
            }
            let rel = if prefix.is_empty() { name } else { format!("{}/{}", prefix, name) };
            let kind = entry.file_type().map_err(|e| format!("Failed to read {}: {}", entry.path().display(), e))?;
            if kind.is_dir() {
                stack.push((entry.path(), rel));
            } else if kind.is_file() {
                let (size, sha256) = sha256_file(&entry.path())?;
                files.push(ModsManifestFile { path: rel, size, sha256 });
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ModsManifest {
        schema: MODS_MANIFEST_SCHEMA.to_string(),
        base: marker.base.clone(),
        commit: marker.commit.clone(),
        version: marker.version.clone(),
        files,
    })
}

/// Write the manifest of the side folder beside the install record: a temporary file, then a
/// rename.
pub fn write_mods_manifest(slus: &Path, marker: &PackMarker) -> Result<(), String> {
    let manifest = mods_manifest(slus, marker)?;
    let dir = slus.join(&marker.base);
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", MODS_MANIFEST_FILE));
    fs::write(&tmp, text).map_err(|e| format!("Failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, dir.join(MODS_MANIFEST_FILE)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed to write the mods manifest: {}", e)
    })
}

/// Every regular file in `pack`, the download's `replacements/` folder before it is moved into
/// the pack folder `<SLUS>/replacements/<marker.folder>/` (user-customs too: the launcher keeps
/// those by its own rule); paths are relative to it, so they hold in the pack folder. A link
/// anywhere in it is never followed or listed, and a name that is not text is not listed (a
/// launcher then keeps it as the player's). `pack` itself must be a real folder.
pub fn pack_folder_manifest(pack: &Path, marker: &PackMarker) -> Result<ModsManifest, String> {
    let pack = pack.to_path_buf();
    match fs::symlink_metadata(&pack) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(format!("{} is not a folder", pack.display())),
        Err(e) => return Err(format!("Failed to read {}: {}", pack.display(), e)),
    }
    let mut files = Vec::new();
    let mut stack = vec![(pack.clone(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
            let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
            let rel = if prefix.is_empty() { name } else { format!("{}/{}", prefix, name) };
            let kind = entry.file_type().map_err(|e| format!("Failed to read {}: {}", entry.path().display(), e))?;
            if kind.is_dir() {
                stack.push((entry.path(), rel));
            } else if kind.is_file() {
                let (size, sha256) = sha256_file(&entry.path())?;
                files.push(ModsManifestFile { path: rel, size, sha256 });
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(ModsManifest {
        schema: PACK_FOLDER_MANIFEST_SCHEMA.to_string(),
        base: marker.base.clone(),
        commit: marker.commit.clone(),
        version: marker.version.clone(),
        files,
    })
}

/// Write the pack folder's record (built by [`pack_folder_manifest`] before the move) beside the
/// install record: a temporary file, then a rename.
pub fn write_pack_folder_manifest(slus: &Path, marker: &PackMarker, manifest: &ModsManifest) -> Result<(), String> {
    let dir = slus.join(&marker.base);
    let text = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", PACK_FOLDER_MANIFEST_FILE));
    fs::write(&tmp, text).map_err(|e| format!("Failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, dir.join(PACK_FOLDER_MANIFEST_FILE)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed to write the pack folder manifest: {}", e)
    })
}

pub fn read_marker(slus: &Path, base: &str) -> Option<PackMarker> {
    let text = fs::read_to_string(slus.join(base).join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn write_marker(slus: &Path, marker: &PackMarker) -> Result<(), String> {
    let dir = slus.join(&marker.base);
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create {}: {}", dir.display(), e))?;
    let text = serde_json::to_string_pretty(marker).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{}.tmp", MARKER_FILE));
    fs::write(&tmp, text).map_err(|e| format!("Failed to write {}: {}", tmp.display(), e))?;
    fs::rename(&tmp, dir.join(MARKER_FILE)).map_err(|e| format!("Failed to write the install record: {}", e))
}

/// After a sync: rename the one pack folder to `marker.folder` (a single rename, so there is
/// never a second folder) and record the new state.
pub fn finish_sync(slus: &Path, base: &str, marker: &PackMarker) -> Result<(), String> {
    let replacements = slus.join(REPLACEMENTS);
    let found = find_pack_folders(&replacements, base);
    if found.len() != 1 {
        return Err(format!("Expected one texture pack folder for {}, found {}", base, found.len()));
    }
    if found[0] != marker.folder {
        let dest = replacements.join(&marker.folder);
        if dest.exists() {
            return Err(format!("Cannot rename the texture pack: {} already exists", dest.display()));
        }
        fs::rename(replacements.join(&found[0]), &dest)
            .map_err(|e| format!("Failed to rename the texture pack folder to {}: {}", marker.folder, e))?;
    }
    write_marker(slus, marker)
}

/// Whether anything of this base's install is there.
pub fn pack_exists(textures_dir: &Path, base: &str) -> bool {
    let slus = textures_dir.join(SLUS_FOLDER);
    !find_pack_folders(&slus.join(REPLACEMENTS), base).is_empty() || slus.join(base).exists()
}

/// Move this base's pack folder and its other files to `<SLUS>/<base>_backup_<time>/`,
/// outside `replacements/`, where the emulator does not load it. Returns the backup's name.
pub fn backup_pack(textures_dir: &Path, base: &str) -> Result<String, String> {
    validate_base(base)?;
    let slus = textures_dir.join(SLUS_FOLDER);
    let name = format!("{}_backup_{}", base, Local::now().format("%Y%m%d_%H%M%S"));
    let backup = slus.join(&name);
    let backup_repl = backup.join(REPLACEMENTS);
    fs::create_dir_all(&backup_repl).map_err(|e| format!("Failed to create {}: {}", backup.display(), e))?;
    for folder in find_pack_folders(&slus.join(REPLACEMENTS), base) {
        move_entry(&slus.join(REPLACEMENTS).join(&folder), &backup_repl.join(&folder))
            .map_err(|e| format!("Failed to back up {}: {}", folder, e))?;
    }
    if slus.join(base).exists() {
        move_entry(&slus.join(base), &backup.join(base)).map_err(|e| format!("Failed to back up {}: {}", base, e))?;
    }
    Ok(name)
}

pub fn delete_pack(textures_dir: &Path, base: &str) -> Result<(), String> {
    validate_base(base)?;
    let slus = textures_dir.join(SLUS_FOLDER);
    for folder in find_pack_folders(&slus.join(REPLACEMENTS), base) {
        fs::remove_dir_all(slus.join(REPLACEMENTS).join(&folder)).map_err(|e| format!("Failed to delete {}: {}", folder, e))?;
    }
    if slus.join(base).exists() {
        fs::remove_dir_all(slus.join(base)).map_err(|e| format!("Failed to delete {}: {}", base, e))?;
    }
    super::pack_fetch::remove_staging(&slus, base);
    Ok(())
}

// --- the lock ------------------------------------------------------------------------

pub fn lock_path(slus: &Path, base: &str) -> PathBuf {
    slus.join(REPLACEMENTS).join(format!(".{}.lock", base))
}

/// Held while an install or a sync runs; removed on drop.
pub struct PackLock {
    path: PathBuf,
}

impl Drop for PackLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Deserialize)]
struct LockHolder {
    holder: Option<String>,
    pid: Option<u32>,
    #[serde(default)]
    started: Option<String>,
}

/// Whether the process that wrote this lock is known to be gone. Linux: no process has its
/// number. Windows: no process has its number, or the one that has it has exited, or (Windows
/// reuses numbers quickly) it started after the lock was written, so it cannot have written it.
/// Anywhere else, and whenever the answer is not known, the holder counts as running.
fn holder_is_gone(pid: u32, started: Option<&str>) -> bool {
    if pid == std::process::id() {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = started;
        return !Path::new("/proc").join(pid.to_string()).exists();
    }
    #[cfg(windows)]
    {
        return windows_holder_is_gone(pid, started);
    }
    #[allow(unreachable_code)]
    {
        let _ = started;
        false
    }
}

#[cfg(windows)]
fn windows_holder_is_gone(pid: u32, started: Option<&str>) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, STILL_ACTIVE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(h) => h,
        // No process has this number; any other refusal (access denied) means one does.
        Err(e) => return e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
    };
    let mut code = 0u32;
    let running = unsafe { GetExitCodeProcess(handle, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32;
    let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    let times = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }.is_ok();
    let _ = unsafe { CloseHandle(handle) };
    if !running {
        return true;
    }
    let ticks = ((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64;
    match (times, started.and_then(lock_started_unix_ms)) {
        (true, Some(lock_ms)) => started_after_lock(filetime_to_unix_ms(ticks), lock_ms),
        _ => false,
    }
}

/// The lock's `started` (RFC 3339) in milliseconds since 1970.
#[cfg_attr(not(windows), allow(dead_code))]
fn lock_started_unix_ms(started: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(started.trim()).ok().map(|t| t.timestamp_millis())
}

/// A Windows FILETIME (100 ns steps since 1601) in milliseconds since 1970.
#[cfg_attr(not(windows), allow(dead_code))]
fn filetime_to_unix_ms(ticks: u64) -> i64 {
    (ticks / 10_000) as i64 - 11_644_473_600_000
}

/// Whether a process created at `created_ms` started after a lock written at `lock_ms`. The
/// holder writes its lock after it starts, so such a process did not write it. Two seconds of
/// slack cover the clocks' coarseness.
#[cfg_attr(not(windows), allow(dead_code))]
fn started_after_lock(created_ms: i64, lock_ms: i64) -> bool {
    created_ms > lock_ms + 2_000
}

pub fn acquire_lock(slus: &Path, base: &str, purpose: &str) -> Result<PackLock, String> {
    let path = lock_path(slus, base);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create {}: {}", parent.display(), e))?;
    }
    for _ in 0..2 {
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let body = serde_json::json!({
                    "holder": LOCK_HOLDER,
                    "pid": std::process::id(),
                    "purpose": purpose,
                    "started": Local::now().to_rfc3339(),
                });
                let _ = file.write_all(body.to_string().as_bytes());
                return Ok(PackLock { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let text = fs::read_to_string(&path).unwrap_or_default();
                let holder: Option<LockHolder> = serde_json::from_str(&text).ok();
                let name = holder.as_ref().and_then(|h| h.holder.clone()).unwrap_or_else(|| "another program".to_string());
                match holder.as_ref().and_then(|h| h.pid.map(|pid| (pid, h.started.clone()))) {
                    Some((pid, started)) if holder_is_gone(pid, started.as_deref()) => {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    _ => {
                        return Err(format!(
                            "The texture pack is in use by {} (lock file {}). Try again when it has finished.",
                            name,
                            path.display()
                        ))
                    }
                }
            }
            Err(e) => return Err(format!("Failed to create the lock file {}: {}", path.display(), e)),
        }
    }
    Err(format!("The texture pack is in use (lock file {})", path.display()))
}

// --- the launcher's command line -------------------------------------------------------

/// What a launcher asked for on the command line.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LaunchRequest {
    /// Always "penguinscreen2" today.
    pub target: String,
    /// PenguinScreen2's texture folder (the parent of the game's folder).
    pub textures_dir: String,
    pub pack: PackTarget,
}

/// `--target penguinscreen2 --textures-dir <dir> --ref <tag or branch> [--pack-base <base>]`,
/// each also as `--flag=value`. No `--target`: None (the window opens as usual). Without
/// `--pack-base` the base is read from the ref ([`base_for_ref`]); a ref that is not a version
/// number then needs `--pack-base`.
pub fn parse_launch_args(args: &[String]) -> Result<Option<LaunchRequest>, String> {
    let mut target = None;
    let mut textures_dir = None;
    let mut git_ref = None;
    let mut base = None;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let slot = match flag.as_str() {
            "--target" => &mut target,
            "--textures-dir" => &mut textures_dir,
            "--ref" => &mut git_ref,
            "--pack-base" => &mut base,
            _ => {
                i += 1;
                continue;
            }
        };
        let value = match inline {
            Some(v) => v,
            None => {
                i += 1;
                args.get(i).cloned().ok_or_else(|| format!("{} needs a value", flag))?
            }
        };
        *slot = Some(value);
        i += 1;
    }
    let target = match target {
        None if textures_dir.is_none() && git_ref.is_none() && base.is_none() => return Ok(None),
        None => return Err("--textures-dir, --ref and --pack-base need --target penguinscreen2".to_string()),
        Some(t) => t,
    };
    if target != "penguinscreen2" {
        return Err(format!("Unknown --target '{}' (the only one is penguinscreen2)", target));
    }
    let textures_dir = textures_dir.filter(|d| !d.is_empty()).ok_or("--target penguinscreen2 needs --textures-dir")?;
    let git_ref = git_ref.filter(|r| !r.is_empty()).ok_or("--target penguinscreen2 needs --ref (a release tag, main, or a commit)")?;
    // No base given: the one the release's version number names (2026-12-12: the repository's
    // own name, `madden09deluxe`, made a folder no PenguinScreen2 profile asks for, so the pack
    // was never loaded).
    let base = match base {
        Some(b) => b,
        None => base_for_ref(&git_ref).ok_or_else(|| no_base_for_ref(&git_ref))?,
    };
    validate_base(&base)?;
    Ok(Some(LaunchRequest { target, textures_dir, pack: PackTarget { base, git_ref } }))
}

static LAUNCH_REQUEST: OnceLock<Result<Option<LaunchRequest>, String>> = OnceLock::new();

/// Read the command line once, at start.
pub fn read_launch_request() {
    let args: Vec<String> = std::env::args().collect();
    let _ = LAUNCH_REQUEST.set(parse_launch_args(&args));
}

/// What the launcher asked for, if anything. The window uses it so the player is not asked again.
#[tauri::command]
pub fn get_launch_request() -> Result<Option<LaunchRequest>, String> {
    LAUNCH_REQUEST.get().cloned().unwrap_or(Ok(None))
}

#[cfg(test)]
#[path = "pack_target_tests.rs"]
mod tests;
