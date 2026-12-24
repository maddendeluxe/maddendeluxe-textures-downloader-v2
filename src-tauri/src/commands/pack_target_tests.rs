// Tests for the PenguinScreen2 install target (pack_target.rs).
use super::*;
use regex::Regex;
use std::collections::BTreeSet;

/// The folder rule PenguinScreen2 applies to a pack named by a profile or a conversion.
const EMULATOR_FOLDER_RULE: &str = r"^[a-z0-9]+(?:-[a-z0-9]+)*--v[0-9][0-9a-z.\-]*$";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pack-target-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Every file under `root`, relative, with forward slashes.
fn files_under(root: &Path) -> BTreeSet<String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = BTreeSet::new();
    if root.is_dir() {
        walk(root, root, &mut out);
    }
    out
}

/// What a sparse checkout of the pack's game folder holds (the shape of the real pack).
const CHECKOUT: &[&str] = &[
    "09JSGME.exe",
    "JSGME README.txt",
    "MODS/Some Mod/replacements/- 1 2 user-customs/m.png",
    "Memcard and Max files for MODS/card.ps2",
    "alternates/alt.png",
    "replacements/teams/a.png",
    "replacements/teams/b.png",
    "replacements/- 1 2 user-customs/readme.txt",
];

fn checkout(root: &Path) -> PathBuf {
    let dir = root.join("checkout");
    for rel in CHECKOUT {
        write(&dir.join(rel), rel);
    }
    dir
}

fn marker(folder: &str) -> PackMarker {
    PackMarker {
        base: "madden09deluxe-0-6-1".to_string(),
        git_ref: "v0.6.1-beta".to_string(),
        commit: "0a171c87a3c926986e335d232d46bd11938a7077".to_string(),
        version: "0.6.1-beta".to_string(),
        folder: folder.to_string(),
    }
}

// --- the version and the folder name ---------------------------------------------

#[test]
fn a_release_tag_names_the_version() {
    let sha = "0a171c87a3c926986e335d232d46bd11938a7077";
    assert_eq!(pack_version("v0.6.1-beta", sha, "2026-10-02T10:00:00Z"), "0.6.1-beta");
    assert_eq!(pack_version("v0.6.1-beta-alphafix", sha, "2026-10-02T10:00:00Z"), "0.6.1-beta-alphafix");
    assert_eq!(pack_version("V0.7_RC1", sha, "2026-10-02T10:00:00Z"), "0.7-rc1");
}

#[test]
fn main_and_a_tag_that_is_not_a_number_name_the_commit() {
    let sha = "5cbfe8f9aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(pack_version("main", sha, "2026-10-02T10:00:00Z"), "20261002-5cbfe8f-main");
    assert_eq!(pack_version("releases", "A11434CEE0EB", "2026-09-01T00:00:00+02:00"), "20260901-a11434c-releases");
}

#[test]
fn a_commit_names_no_version_and_its_folder_is_date_and_short_id() {
    let full = "89e741f0aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    // 89e741f starts with digits: read as a tag it would be version "89e741f" and base madden09deluxe-89.
    assert!(is_commit_ref("89e741f") && is_commit_ref(full) && is_commit_ref("D30A1D5"));
    assert!(!is_commit_ref("main") && !is_commit_ref("v0.7-beta") && !is_commit_ref("abc123") && !is_commit_ref("0.7"));
    assert_eq!(base_for_ref("89e741f"), None);
    assert_eq!(base_for_ref(full), None);
    assert_eq!(pack_version("89e741f", full, "2026-12-14T10:40:51Z"), "20261214-89e741f");
    assert_eq!(pack_version("d30a1d5", "d30a1d5d7f8e80aebb531234cce516bfcbf58c2b", "2026-12-14T20:25:20Z"), "20261214-d30a1d5");
    // Tags and branches are named as before.
    assert_eq!(base_for_ref("v0.7-beta").as_deref(), Some("madden09deluxe-0-7"));
    assert_eq!(pack_version("main", full, "2026-12-14T10:40:51Z"), "20261214-89e741f-main");
    let request = parse_launch_args(&args(&[
        "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "89e741f", "--pack-base", "madden09deluxe-0-7",
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(request.pack.git_ref, "89e741f");
    assert_eq!(request.pack.base, "madden09deluxe-0-7");
    // A commit with no --pack-base: no base can be read from it, so the request is refused.
    assert!(parse_launch_args(&args(&["--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "89e741f"])).is_err());
}

#[test]
fn every_folder_name_passes_the_emulator_rule() {
    let rule = Regex::new(EMULATOR_FOLDER_RULE).unwrap();
    let sha = "0a171c87a3c926986e335d232d46bd11938a7077";
    for git_ref in ["v0.1-beta", "v0.6.1-beta", "v0.6.1-beta-alphafix", "main", "releases", "Feature/Big_Thing", "v1..2--x", "89e741f", "d30a1d5d7f8e80aebb531234cce516bfcbf58c2b"] {
        let version = pack_version(git_ref, sha, "2026-10-02T10:00:00Z");
        let folder = pack_folder_name("madden09deluxe-0-6-1", &version).unwrap();
        assert!(rule.is_match(&folder), "{} -> {} breaks the emulator's folder rule", git_ref, folder);
        assert!(folder.starts_with("madden09deluxe-0-6-1--v"));
    }
}

#[test]
fn a_bad_base_name_is_refused() {
    for base in ["", "Madden09", "a--b", "-a", "a-", "replacements", "dumps", "a b", "../x"] {
        assert!(validate_base(base).is_err(), "base {:?} was accepted", base);
    }
    assert!(validate_base("madden09deluxe-0-6-1").is_ok());
    assert_eq!(default_base(), "madden09deluxe");
}

// --- installing into the emulator's folder ------------------------------------------

#[test]
fn install_puts_the_replacements_in_one_versioned_folder() {
    let root = scratch("place");
    let slus = root.join("textures").join(SLUS_FOLDER);
    // The emulator's dumps and another version's pack are already there.
    write(&slus.join("dumps/d.png"), "dump");
    write(&slus.join("replacements/madden09deluxe-0-6--v0.6-beta/old.png"), "other version");
    write(&slus.join("replacements/my-pack--v1/y.png"), "player");
    let src = checkout(&root);
    let folder = "madden09deluxe-0-6-1--v0.6.1-beta";

    let placed = place_pack(&src, &slus, "madden09deluxe-0-6-1", folder, &marker(folder)).unwrap();
    assert_eq!(placed, slus.join("replacements").join(folder));

    // Exactly one folder for this base, holding exactly the pack's replacements/ contents.
    assert_eq!(find_pack_folders(&slus.join("replacements"), "madden09deluxe-0-6-1"), vec![folder.to_string()]);
    let expected: BTreeSet<String> = CHECKOUT.iter().filter_map(|p| p.strip_prefix("replacements/")).map(String::from).collect();
    assert_eq!(files_under(&placed), expected);

    // MODS, alternates and JSGME sit beside replacements/, in <SLUS>/<base>/, never in the pack folder.
    let extras = slus.join("madden09deluxe-0-6-1");
    let expected_extras: BTreeSet<String> = CHECKOUT.iter().filter(|p| !p.starts_with("replacements/")).map(|p| p.to_string()).collect();
    let mut got_extras = files_under(&extras);
    got_extras.remove(MARKER_FILE);
    got_extras.remove(".pack-mods-manifest.json");
    // Updated 2026-12-10 (pack folder, REMAINING 2.14): the third record, the pack folder's.
    got_extras.remove(".pack-folder-manifest.json");
    assert_eq!(got_extras, expected_extras);

    // The marker says what is installed.
    assert_eq!(read_marker(&slus, "madden09deluxe-0-6-1"), Some(marker(folder)));

    // Nothing else changed.
    assert!(slus.join("dumps/d.png").is_file());
    assert!(slus.join("replacements/madden09deluxe-0-6--v0.6-beta/old.png").is_file());
    assert!(slus.join("replacements/my-pack--v1/y.png").is_file());
    let mut top: Vec<String> = fs::read_dir(slus.join("replacements")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    top.sort();
    assert_eq!(top, vec!["madden09deluxe-0-6--v0.6-beta", folder, "my-pack--v1"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn install_refuses_a_second_folder_for_the_same_base() {
    let root = scratch("second");
    let slus = root.join("textures").join(SLUS_FOLDER);
    write(&slus.join("replacements/madden09deluxe-0-6-1--v0.6.1-beta/a.png"), "x");
    let src = checkout(&root);
    let folder = "madden09deluxe-0-6-1--v20261002-5cbfe8f-main";
    assert!(place_pack(&src, &slus, "madden09deluxe-0-6-1", folder, &marker(folder)).is_err());
    assert_eq!(find_pack_folders(&slus.join("replacements"), "madden09deluxe-0-6-1").len(), 1);
    assert!(!slus.join("replacements").join(folder).exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn existing_pack_backup_and_delete_touch_only_that_pack() {
    let root = scratch("backup");
    let textures = root.join("textures");
    let slus = textures.join(SLUS_FOLDER);
    let base = "madden09deluxe-0-6-1";
    write(&slus.join("replacements/madden09deluxe-0-6-1--v0.6.1-beta/a.png"), "x");
    write(&slus.join("madden09deluxe-0-6-1/MODS/m.png"), "m");
    write(&slus.join("replacements/other--v1/o.png"), "o");
    write(&slus.join("dumps/d.png"), "d");
    assert!(pack_exists(&textures, base));
    assert!(!pack_exists(&textures, "other-base"));

    let backup = backup_pack(&textures, base).unwrap();
    assert!(!pack_exists(&textures, base));
    assert!(!backup.contains("--v"), "a backup must not look like a pack to the emulator");
    assert!(slus.join(&backup).join("replacements/madden09deluxe-0-6-1--v0.6.1-beta/a.png").is_file());
    assert!(slus.join(&backup).join("madden09deluxe-0-6-1/MODS/m.png").is_file());

    write(&slus.join("replacements/madden09deluxe-0-6-1--v0.6.1-beta/a.png"), "x");
    write(&slus.join("madden09deluxe-0-6-1/MODS/m.png"), "m");
    delete_pack(&textures, base).unwrap();
    assert!(!pack_exists(&textures, base));
    assert!(slus.join("replacements/other--v1/o.png").is_file());
    assert!(slus.join("dumps/d.png").is_file());
    let _ = fs::remove_dir_all(&root);
}

// --- keeping the name in step after a sync -----------------------------------------

#[test]
fn a_sync_that_changes_the_version_renames_the_one_folder() {
    let root = scratch("rename");
    let slus = root.join(SLUS_FOLDER);
    let repl = slus.join("replacements");
    let base = "madden09deluxe-0-6-1";
    write(&repl.join("madden09deluxe-0-6-1--v20261001-1111111-main/teams/a.png"), "a");
    write(&slus.join("madden09deluxe-0-6-1").join(MARKER_FILE), "{}");
    write_marker(&slus, &marker("madden09deluxe-0-6-1--v20261001-1111111-main")).unwrap();

    let new_folder = "madden09deluxe-0-6-1--v20261002-5cbfe8f-main";
    let mut m = marker(new_folder);
    m.commit = "5cbfe8f9".to_string();
    finish_sync(&slus, base, &m).unwrap();
    assert_eq!(find_pack_folders(&repl, base), vec![new_folder.to_string()]);
    assert!(repl.join(new_folder).join("teams/a.png").is_file());
    assert_eq!(read_marker(&slus, base), Some(m.clone()));

    // Same version again: nothing moves.
    finish_sync(&slus, base, &m).unwrap();
    assert_eq!(find_pack_folders(&repl, base), vec![new_folder.to_string()]);

    // The destination already taken (should never happen): refused, nothing moved.
    fs::create_dir_all(repl.join("madden09deluxe-0-6-1--v0.7")).unwrap();
    assert!(finish_sync(&slus, base, &marker("madden09deluxe-0-6-1--v0.7")).is_err());
    assert!(repl.join(new_folder).join("teams/a.png").is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_layout_maps_pack_paths_into_the_emulator_folder() {
    let root = scratch("layout");
    let textures = root.join("textures");
    let slus = textures.join(SLUS_FOLDER);
    let folder = "madden09deluxe--v0.6.1-beta";
    fs::create_dir_all(slus.join("replacements").join(folder)).unwrap();
    let pack = PackTarget { base: "madden09deluxe".to_string(), git_ref: "v0.6.1-beta".to_string() };
    let layout = Layout::resolve(&textures, Some(&pack)).unwrap();
    assert_eq!(layout.local_path("replacements/teams/a.png"), slus.join("replacements").join(folder).join("teams/a.png"));
    assert_eq!(layout.local_path("alternates/c.png"), slus.join("madden09deluxe/alternates/c.png"));
    assert_eq!(layout.local_path("JSGME README.txt"), slus.join("madden09deluxe/JSGME README.txt"));
    assert_eq!(layout.root_for("replacements/teams/a.png"), slus.join("replacements").join(folder));
    assert_eq!(layout.root_for("alternates/c.png"), slus.join("madden09deluxe"));

    // The old target is the identity under <dir>/<SLUS>.
    let old = Layout::resolve(&textures, None).unwrap();
    assert_eq!(old.local_path("replacements/teams/a.png"), slus.join("replacements/teams/a.png"));
    assert_eq!(old.root_for("replacements/teams/a.png"), slus);

    // No folder, or two folders, for the base: refused.
    let none = PackTarget { base: "nothing-here".to_string(), git_ref: "main".to_string() };
    assert!(Layout::resolve(&textures, Some(&none)).is_err());
    fs::create_dir_all(slus.join("replacements/madden09deluxe--v0.7")).unwrap();
    assert!(Layout::resolve(&textures, Some(&pack)).is_err());
    let _ = fs::remove_dir_all(&root);
}

// --- the lock the launcher shares --------------------------------------------------

#[test]
fn the_lock_is_exclusive_and_released() {
    let root = scratch("lock");
    let slus = root.join(SLUS_FOLDER);
    let base = "madden09deluxe-0-6-1";
    let path = lock_path(&slus, base);
    assert_eq!(path, slus.join("replacements/.madden09deluxe-0-6-1.lock"));
    {
        let _held = acquire_lock(&slus, base, "sync").unwrap();
        assert!(path.is_file());
        let err = acquire_lock(&slus, base, "sync").err().expect("a second holder was let in");
        assert!(err.contains("in use"), "{}", err);
    }
    assert!(!path.exists(), "the lock was not released");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_downloader_refuses_while_the_launcher_holds_the_lock() {
    let root = scratch("launcher-lock");
    let slus = root.join(SLUS_FOLDER);
    let base = "madden09deluxe-0-6-1";
    // A live holder: this test's own process stands in for the launcher.
    write(&lock_path(&slus, base), &format!("{{\"holder\":\"launcher\",\"pid\":{}}}", std::process::id()));
    let err = acquire_lock(&slus, base, "sync").err().expect("the downloader ran while the launcher held the pack");
    assert!(err.contains("launcher"), "{}", err);
    assert!(lock_path(&slus, base).is_file(), "the launcher's lock was removed");
    // A lock nobody can be identified as holding is respected too.
    write(&lock_path(&slus, base), "garbage");
    assert!(acquire_lock(&slus, base, "sync").is_err());
    let _ = fs::remove_dir_all(&root);
}

#[cfg(target_os = "linux")]
#[test]
fn a_lock_left_by_a_process_that_is_gone_is_taken_over() {
    let root = scratch("stale-lock");
    let slus = root.join(SLUS_FOLDER);
    let base = "madden09deluxe-0-6-1";
    write(&lock_path(&slus, base), "{\"holder\":\"launcher\",\"pid\":2147483646}");
    let held = acquire_lock(&slus, base, "sync").expect("a dead holder's lock was not taken over");
    let text = fs::read_to_string(lock_path(&slus, base)).unwrap();
    assert!(text.contains("textures-downloader"), "{}", text);
    drop(held);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_process_that_started_after_the_lock_did_not_write_it() {
    // Windows reuses process numbers: a running process with the lock's number that started after
    // the lock was written is another program, and the lock is stale.
    let lock = lock_started_unix_ms("2026-12-23T16:24:53.520426500-06:00").unwrap();
    assert_eq!(lock, 1_798_064_693_520);
    assert!(started_after_lock(lock + 60_000, lock));
    assert!(!started_after_lock(lock - 5_000, lock), "the holder itself started before its lock");
    assert!(!started_after_lock(lock + 1_000, lock), "within the clocks' slack");
    assert_eq!(lock_started_unix_ms("not a time"), None);
    // 2026-12-23 22:24:53.520 UTC as a FILETIME.
    assert_eq!(filetime_to_unix_ms(134_425_382_935_200_000), 1_798_064_693_520);
    assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), 0, "1970 in FILETIME steps");
}

#[test]
fn the_lock_s_own_holder_and_a_live_one_are_never_gone() {
    assert!(!holder_is_gone(std::process::id(), None));
    assert!(!holder_is_gone(std::process::id(), Some("2026-12-23T16:24:53-06:00")));
}

// --- the launcher's command line ----------------------------------------------------

fn args(list: &[&str]) -> Vec<String> {
    std::iter::once("downloader").chain(list.iter().copied()).map(String::from).collect()
}

#[test]
fn the_launcher_command_line_is_read() {
    assert_eq!(parse_launch_args(&args(&[])).unwrap(), None);
    let req = parse_launch_args(&args(&[
        "--target", "penguinscreen2",
        "--textures-dir", "/home/p/.config/PenguinScreen2/textures",
        "--ref", "v0.6.1-beta-alphafix",
        "--pack-base", "madden09deluxe-0-6-1",
    ])).unwrap().unwrap();
    assert_eq!(req.target, "penguinscreen2");
    assert_eq!(req.textures_dir, "/home/p/.config/PenguinScreen2/textures");
    assert_eq!(req.pack, PackTarget { base: "madden09deluxe-0-6-1".to_string(), git_ref: "v0.6.1-beta-alphafix".to_string() });

    let short = parse_launch_args(&args(&["--target=penguinscreen2", "--textures-dir=/t", "--ref=main", "--pack-base=madden09deluxe-0-6-1"])).unwrap().unwrap();
    assert_eq!(short.pack.base, "madden09deluxe-0-6-1");
    assert_eq!(short.pack.git_ref, "main");

    // Unrelated flags are left to their own readers.
    assert_eq!(parse_launch_args(&args(&["--diagnose-open", "https://x"])).unwrap(), None);
    // A request that cannot be honoured is an error, never a silent default.
    assert!(parse_launch_args(&args(&["--target", "penguinscreen2", "--ref", "main"])).is_err());
    assert!(parse_launch_args(&args(&["--target", "penguinscreen2", "--textures-dir", "/t"])).is_err());
    assert!(parse_launch_args(&args(&["--target", "pcsx2-other", "--textures-dir", "/t", "--ref", "main"])).is_err());
    assert!(parse_launch_args(&args(&["--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "main", "--pack-base", "Bad Name"])).is_err());
    assert!(parse_launch_args(&args(&["--textures-dir", "/t", "--ref", "main"])).is_err());
}

/// 2026-12-12 (rig rehearsal): with no --pack-base the folder was named after the repository
/// (`madden09deluxe--v0.6.1-beta`), which no PenguinScreen2 profile asks for, so the pack never
/// loaded. The base now comes from the release's version number. Uses only names the old
/// downloader has, so it compiles there and fails there.
#[test]
fn with_no_pack_base_the_base_comes_from_the_release() {
    let req = |r: &str| parse_launch_args(&args(&["--target", "penguinscreen2", "--textures-dir", "/t", "--ref", r]));
    assert_eq!(req("v0.6.1-beta").unwrap().unwrap().pack.base, "madden09deluxe-0-6-1");
    assert_eq!(req("v0.6.1-beta-alphafix").unwrap().unwrap().pack.base, "madden09deluxe-0-6-1");
    assert_eq!(req("0.7").unwrap().unwrap().pack.base, "madden09deluxe-0-7");
    // main, or a tag that is not a version number: which game version it is for is not in
    // its name, so the request is refused rather than given a name no profile asks for.
    assert!(req("main").is_err());
    assert!(req("beta-alphafix").is_err());
    // A base given is used as given.
    let given = parse_launch_args(&args(&["--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "v0.6.1-beta", "--pack-base", "my-pack"]));
    assert_eq!(given.unwrap().unwrap().pack.base, "my-pack");
}

#[test]
fn base_for_ref_reads_the_version_number() {
    assert_eq!(base_for_ref("v0.6.1-beta").as_deref(), Some("madden09deluxe-0-6-1"));
    assert_eq!(base_for_ref("V1.0").as_deref(), Some("madden09deluxe-1-0"));
    assert_eq!(base_for_ref("v1.0.").as_deref(), Some("madden09deluxe-1-0"));
    assert_eq!(base_for_ref("2"), Some("madden09deluxe-2".to_string()));
    assert_eq!(base_for_ref("main"), None);
    assert_eq!(base_for_ref("v"), None);
    assert_eq!(base_for_ref(""), None);
    for r in ["v0.6.1-beta", "v1.0", "2"] {
        assert!(validate_base(&base_for_ref(r).unwrap()).is_ok(), "{r}");
    }
    assert!(no_base_for_ref("main").contains("--pack-base"));
}

// --- the mods manifest (.pack-mods-manifest.json) ------------------------------------
//
// These name the file and its fields literally, so they compile against a downloader
// without the manifest and fail there.

const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn read_json(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{} not readable: {}", path.display(), e));
    serde_json::from_str(&text).unwrap()
}

/// (path, size, sha256) of each manifest entry, in file order.
fn manifest_entries(manifest: &serde_json::Value) -> Vec<(String, u64, String)> {
    manifest["files"]
        .as_array()
        .expect("files is a list")
        .iter()
        .map(|f| (f["path"].as_str().unwrap().to_string(), f["size"].as_u64().unwrap(), f["sha256"].as_str().unwrap().to_string()))
        .collect()
}

#[test]
fn install_writes_a_manifest_of_exactly_the_mods_files_it_placed() {
    let root = scratch("manifest");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    write(&src.join("MODS/Other Mod/abc.txt"), "abc");
    write(&src.join("MODS/Other Mod/deep/empty.dat"), "");
    let folder = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", folder, &marker(folder)).unwrap();

    let side = slus.join("madden09deluxe-0-6-1");
    let manifest = read_json(&side.join(".pack-mods-manifest.json"));
    // Updated 2026-12-09 (side folder, REMAINING 2.4): v2, the whole side folder.
    assert_eq!(manifest["schema"], "mdl.ps2.pack-mods-manifest.v2");
    assert_eq!(manifest["base"], "madden09deluxe-0-6-1");
    assert_eq!(manifest["commit"], "0a171c87a3c926986e335d232d46bd11938a7077");
    assert_eq!(manifest["version"], "0.6.1-beta");

    let m_png = "MODS/Some Mod/replacements/- 1 2 user-customs/m.png";
    let entries = manifest_entries(&manifest);
    let paths: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    // Every file in the side folder (MODS/, alternates/, the memory card folder, the JSGME
    // files), never the records, sorted. Updated 2026-12-09: it was MODS/ only.
    assert_eq!(
        paths,
        vec![
            "09JSGME.exe",
            "JSGME README.txt",
            "MODS/Other Mod/abc.txt",
            "MODS/Other Mod/deep/empty.dat",
            m_png,
            "Memcard and Max files for MODS/card.ps2",
            "alternates/alt.png",
        ]
    );
    // Sizes and hashes of what is on disk; two are known constants, measured apart from the code.
    assert_eq!(entries[2], ("MODS/Other Mod/abc.txt".to_string(), 3, SHA256_ABC.to_string()));
    assert_eq!(entries[3], ("MODS/Other Mod/deep/empty.dat".to_string(), 0, SHA256_EMPTY.to_string()));
    assert_eq!(entries[4].1, m_png.len() as u64);
    assert!(entries[4].2.len() == 64 && entries[4].2.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    // Each listed path is where the file is.
    for (path, size, _) in &entries {
        assert_eq!(fs::metadata(side.join(path)).unwrap().len(), *size, "{}", path);
    }

    // The install record keeps exactly its five fields, and no temporary file is left.
    let record = read_json(&side.join(MARKER_FILE));
    let mut keys: Vec<&String> = record.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["base", "commit", "folder", "gitRef", "version"]);
    assert_eq!(read_marker(&slus, "madden09deluxe-0-6-1"), Some(marker(folder)));
    assert!(!side.join(".pack-mods-manifest.json.tmp").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_pack_without_a_mods_folder_gets_an_empty_manifest() {
    let root = scratch("manifest-empty");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = root.join("checkout");
    write(&src.join("replacements/teams/a.png"), "a");
    write(&src.join("alternates/alt.png"), "alt");
    let folder = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", folder, &marker(folder)).unwrap();
    let manifest = read_json(&slus.join("madden09deluxe-0-6-1/.pack-mods-manifest.json"));
    // Updated 2026-12-09: v2 lists the side folder, so alternates/ is in it; no MODS/ entry.
    assert_eq!(manifest["schema"], "mdl.ps2.pack-mods-manifest.v2");
    let paths: Vec<String> = manifest_entries(&manifest).into_iter().map(|e| e.0).collect();
    assert_eq!(paths, vec!["alternates/alt.png".to_string()], "{}", manifest);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn the_manifest_never_lists_or_follows_a_link() {
    let root = scratch("manifest-link");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let outside = root.join("outside");
    write(&outside.join("secret.txt"), "not the pack's");
    fs::create_dir_all(src.join("MODS/Link Mod")).unwrap();
    std::os::unix::fs::symlink(&outside, src.join("MODS/Link Mod/dir-link")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), src.join("MODS/Link Mod/file-link.txt")).unwrap();
    let folder = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", folder, &marker(folder)).unwrap();
    let manifest = read_json(&slus.join("madden09deluxe-0-6-1/.pack-mods-manifest.json"));
    let paths: Vec<String> = manifest_entries(&manifest).into_iter().map(|e| e.0).collect();
    // Updated 2026-12-09: v2 lists the whole side folder; still no link and nothing it points at.
    assert_eq!(
        paths,
        vec![
            "09JSGME.exe",
            "JSGME README.txt",
            "MODS/Some Mod/replacements/- 1 2 user-customs/m.png",
            "Memcard and Max files for MODS/card.ps2",
            "alternates/alt.png",
        ],
        "a link was listed or followed"
    );
    let _ = fs::remove_dir_all(&root);
}

/// End to end, run by hand: the install's clone, sparse checkout and placing, from a local
/// pack repository (no network, no window). PACK_E2E_REPO is the repository, PACK_E2E_REF a
/// tag or branch in it, PACK_E2E_TEXTURES the emulator's texture folder, PACK_E2E_BASE the
/// base (default madden09deluxe-0-6-1). The same git arguments as `sparse_download`, minus
/// the progress terminal and the blob filter.
#[test]
#[ignore]
fn e2e_install_from_a_local_pack_repository() {
    use std::process::Command;
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("set {}", k));
    let (repo, git_ref, textures) = (var("PACK_E2E_REPO"), var("PACK_E2E_REF"), PathBuf::from(var("PACK_E2E_TEXTURES")));
    let base = std::env::var("PACK_E2E_BASE").unwrap_or_else(|_| "madden09deluxe-0-6-1".to_string());
    let slus = textures.join(SLUS_FOLDER);
    let tmp = textures.join("_e2e_clone");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git").args(args).current_dir(&tmp).output().unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let url = format!("file://{}", repo);
    git(&["clone", "--depth=1", "--sparse", "--branch", &git_ref, &url, "."]);
    git(&["sparse-checkout", "set", crate::config::SPARSE_PATH]);
    let line = git(&["log", "-1", "--format=%H %cI"]);
    let (sha, date) = line.split_once(' ').unwrap();
    let version = pack_version(&git_ref, sha, date);
    let folder = pack_folder_name(&base, &version).unwrap();
    let m = PackMarker { base: base.clone(), git_ref: git_ref.clone(), commit: sha.to_string(), version, folder: folder.clone() };
    let _lock = acquire_lock(&slus, &base, "install").unwrap();
    let placed = place_pack(&tmp.join("textures").join(SLUS_FOLDER), &slus, &base, &folder, &m);
    let _ = fs::remove_dir_all(&tmp);
    println!("E2E-INSTALLED {} commit {}", placed.unwrap().display(), sha);
}

// --- the blind check's fixes (2026-12-09): no pack-shipped records, undo on a failed write ---

/// Nothing of the install is left: no pack folder, no side folder.
fn nothing_placed(slus: &Path) -> bool {
    find_pack_folders(&slus.join(REPLACEMENTS), "madden09deluxe-0-6-1").is_empty() && !slus.join("madden09deluxe-0-6-1").exists()
}

/// (e) A pack that ships the downloader's own record names (a file or a folder, a temporary
/// name too) could make a launcher trust records the downloader never wrote: refused, naming
/// the file, before anything moves.
#[test]
fn install_refuses_a_pack_that_ships_the_downloaders_records() {
    for (n, (shipped, folder)) in [(".pack-install.json", false), (".pack-mods-manifest.json", false), (".pack-install.json.tmp", true)]
        .into_iter()
        .enumerate()
    {
        let root = scratch(&format!("shipped-{}", n));
        let slus = root.join("textures").join(SLUS_FOLDER);
        let src = checkout(&root);
        if folder {
            fs::create_dir_all(src.join(shipped)).unwrap();
        } else {
            write(&src.join(shipped), "{}");
        }
        let before = files_under(&src);
        let f = "madden09deluxe-0-6-1--v0.6.1-beta";
        let err = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).expect_err(shipped);
        assert!(err.contains(shipped), "{}: the error does not name it: {}", shipped, err);
        assert!(nothing_placed(&slus), "{}: something was placed", shipped);
        assert_eq!(files_under(&src), before, "{}: the download changed", shipped);
        let _ = fs::remove_dir_all(&root);
    }
}

/// (f) The install's records cannot be written after the moves (here the manifest, because a
/// file under MODS/ cannot be read): the install fails and every entry it placed goes back,
/// so no side folder is left without its records.
#[cfg(unix)]
#[test]
fn a_failed_record_write_leaves_nothing_placed() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("undo");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let locked = src.join("MODS/Some Mod/locked.png");
    write(&locked, "x");
    let before = files_under(&src);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(fs::read(&locked).is_err(), "fixture: needs a user that cannot read a mode-000 file");
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f));
    let moved_back = src.join("MODS/Some Mod/locked.png");
    let _ = fs::set_permissions(&moved_back, fs::Permissions::from_mode(0o644));
    assert!(r.is_err(), "the install succeeded without its records: {:?}", r);
    assert!(nothing_placed(&slus), "placed entries were left: {:?}", files_under(&slus));
    assert_eq!(files_under(&src), before, "the download did not get its entries back");
    let _ = fs::remove_dir_all(&root);
}

// --- the second blind check's attacks (pair 20261209-m09-prune-fixes, its tests/attack.rs) ---
// d1 and d2 fail on c69c665 and pass with the fixes; d3 and d4 held there and are kept as they were.

/// Every non-folder entry under `root` (unreadable folders skipped, so very long paths are fine).
fn count_files(root: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = fs::read_dir(&d) {
            for e in rd.flatten() {
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path())
                } else {
                    n += 1
                }
            }
        }
    }
    n
}

/// d1: the pack ships MODS as a link (git checks links out) to a folder of the player's. The
/// install is refused before anything moves; no record lists the player's files.
#[cfg(unix)]
#[test]
fn d1_a_pack_that_ships_mods_as_a_link_is_refused() {
    let root = scratch("d1");
    let textures = root.join("textures");
    write(&textures.join("SLUS-21523/MODS/Players Mod/replacements/p.png"), "PLAYER-OWN-MOD");
    let src = root.join("tmpdl/textures").join(SLUS_FOLDER);
    write(&src.join("replacements/a/t.png"), "T");
    // Relative to where it would land: <slus>/<base>/MODS -> ../../SLUS-21523/MODS
    std::os::unix::fs::symlink("../../SLUS-21523/MODS", src.join("MODS")).unwrap();
    let slus = textures.join(SLUS_FOLDER);
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f));
    let man = fs::read_to_string(slus.join("madden09deluxe-0-6-1").join(MODS_MANIFEST_FILE)).unwrap_or_default();
    assert!(!man.contains("Players Mod"), "the manifest lists the player's file: {}", man);
    let err = r.expect_err("a MODS link was installed");
    assert!(err.contains("MODS") && err.contains("link"), "{}", err);
    assert!(nothing_placed(&slus), "something was placed: {:?}", files_under(&slus));
    assert_eq!(fs::read_to_string(textures.join("SLUS-21523/MODS/Players Mod/replacements/p.png")).unwrap(), "PLAYER-OWN-MOD");
    assert!(fs::symlink_metadata(src.join("MODS")).unwrap().file_type().is_symlink(), "the download keeps its link");
    let _ = fs::remove_dir_all(&root);
}

/// d1, the manifest itself: a side folder whose MODS is a link is never recorded (the place_pack
/// refusal is the first guard; this is the second, for any other caller).
#[cfg(unix)]
#[test]
fn d1_the_manifest_refuses_a_mods_link() {
    let root = scratch("d1m");
    let slus = root.join("textures").join(SLUS_FOLDER);
    write(&root.join("elsewhere/Players Mod/p.png"), "PLAYER-OWN-MOD");
    fs::create_dir_all(slus.join("madden09deluxe-0-6-1")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), slus.join("madden09deluxe-0-6-1/MODS")).unwrap();
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = mods_manifest(&slus, &marker(f));
    assert!(r.is_err(), "a MODS link was recorded: {:?}", r);
    // The positive control: a real MODS folder is recorded.
    fs::remove_file(slus.join("madden09deluxe-0-6-1/MODS")).unwrap();
    write(&slus.join("madden09deluxe-0-6-1/MODS/Team/t.png"), "T");
    let m = mods_manifest(&slus, &marker(f)).unwrap();
    assert_eq!(m.files.iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), ["MODS/Team/t.png"]);
    let _ = fs::remove_dir_all(&root);
}

/// d2: a case variant of a record name (on a case-folding volume it is the record itself) is
/// refused like the record name.
#[test]
fn d2_a_case_variant_of_a_record_name_is_refused() {
    for (n, shipped) in [".PACK-MODS-MANIFEST.JSON", ".Pack-Install.json", ".pACK-anything"].into_iter().enumerate() {
        let root = scratch(&format!("d2-{}", n));
        let src = root.join("tmpdl/textures").join(SLUS_FOLDER);
        write(&src.join("replacements/a/t.png"), "T");
        write(&src.join(shipped), "{\"schema\":\"forged\"}");
        let slus = root.join("textures").join(SLUS_FOLDER);
        let f = "madden09deluxe-0-6-1--v0.6.1-beta";
        let err = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).expect_err(shipped);
        assert!(err.contains(shipped), "{}: the error does not name it: {}", shipped, err);
        assert!(nothing_placed(&slus), "{}: something was placed", shipped);
        let _ = fs::remove_dir_all(&root);
    }
}

/// d3: the manifest fails after every move (a MODS file whose path is too long only at its new
/// place): the undo gives back the whole checkout and leaves no side folder or pack folder.
#[cfg(unix)]
#[test]
fn d3_a_manifest_that_fails_after_every_move_is_undone() {
    let root = scratch("d3");
    let src = root.join("c/textures").join(SLUS_FOLDER);
    write(&src.join("replacements/a/t.png"), "T");
    write(&src.join("alternates/alt.png"), "ALT");
    let mut deep = src.join("MODS");
    let comp = "d".repeat(200);
    let long_slus = root.join("x".repeat(250)).join("y".repeat(250)).join("textures").join(SLUS_FOLDER);
    while deep.as_os_str().len() + 201 < 3880 {
        deep.push(&comp);
    }
    write(&deep.join("f.png"), "MODFILE");
    let extra = long_slus.as_os_str().len() + "/madden09deluxe-0-6-1".len() - src.as_os_str().len();
    assert!(deep.as_os_str().len() + extra + 6 > 4096, "fixture: the new path must pass PATH_MAX");
    let before = count_files(&src);
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &long_slus, "madden09deluxe-0-6-1", f, &marker(f));
    assert!(r.is_err(), "{:?}", r);
    assert_eq!((before, count_files(&src)), (3, 3), "the checkout did not get its files back");
    assert!(!long_slus.join("madden09deluxe-0-6-1").exists() && !long_slus.join("replacements").join(f).exists());
    assert_eq!(fs::read_dir(long_slus.join(REPLACEMENTS)).map(|r| r.count()).unwrap_or(0), 0);
    let _ = fs::remove_dir_all(&root);
}

/// d4: one move of an extra fails part-way through place_extras (its new name is too long): the
/// undo gives back every entry already moved.
#[cfg(unix)]
#[test]
fn d4_an_extras_move_that_fails_midway_is_undone() {
    let root = scratch("d4");
    let src = root.join("c/textures").join(SLUS_FOLDER);
    write(&src.join("replacements/a/t.png"), "T");
    for i in 0..5 {
        write(&src.join(format!("alt{}/f.png", i)), "A");
    }
    let mut long_slus = root.clone();
    while long_slus.as_os_str().len() < 3600 {
        long_slus.push("z".repeat(100));
    }
    let fill = 3840 - long_slus.as_os_str().len() - 1;
    long_slus.push("f".repeat(fill));
    long_slus.push("textures");
    long_slus.push(SLUS_FOLDER);
    write(&src.join("n".repeat(250)), "LONG");
    let before = count_files(&src);
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &long_slus, "madden09deluxe-0-6-1", f, &marker(f));
    assert!(r.is_err(), "{:?}", r);
    assert_eq!((before, count_files(&src)), (7, 7), "the checkout did not get its entries back");
    assert!(!long_slus.join("madden09deluxe-0-6-1").exists() && !long_slus.join("replacements").join(f).exists());
    let _ = fs::remove_dir_all(&root);
}

// --- the record covers the whole side folder (2026-12-09, REMAINING 2.4) ---------------------
//
// These fail on b6ff67c (MODS/ only, schema v1) and pass when the record lists every file the
// install put in the side folder.

/// s1: every file the install put in the side folder is listed, with its own size and sha256;
/// nothing in the pack folder and none of the records.
#[test]
fn s1_the_record_lists_every_file_the_install_put_in_the_side_folder() {
    let root = scratch("s1");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    write(&src.join("alternates/deep/abc.txt"), "abc");
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).unwrap();
    let side = slus.join("madden09deluxe-0-6-1");
    let manifest = read_json(&side.join(MODS_MANIFEST_FILE));
    assert_eq!(manifest["schema"], "mdl.ps2.pack-mods-manifest.v2");
    let entries = manifest_entries(&manifest);
    let listed: BTreeSet<String> = entries.iter().map(|e| e.0.clone()).collect();
    // Measured apart from the code: every file under the side folder but the two records.
    let mut expected = files_under(&side);
    expected.remove(MARKER_FILE);
    expected.remove(MODS_MANIFEST_FILE);
    // Updated 2026-12-10 (pack folder, REMAINING 2.14): the third record, the pack folder's.
    expected.remove(".pack-folder-manifest.json");
    assert_eq!(listed, expected);
    for want in ["Memcard and Max files for MODS/card.ps2", "alternates/alt.png", "09JSGME.exe", "JSGME README.txt"] {
        assert!(listed.contains(want), "{} not listed: {:?}", want, listed);
    }
    let abc = entries.iter().find(|e| e.0 == "alternates/deep/abc.txt").expect("a deep file outside MODS");
    assert_eq!((abc.1, abc.2.as_str()), (3, SHA256_ABC));
    assert!(!listed.iter().any(|p| p.starts_with("replacements/") || p.to_ascii_lowercase().starts_with(".pack-")), "{:?}", listed);
    let _ = fs::remove_dir_all(&root);
}

/// s2: links outside MODS (at the top of the side folder and in alternates/, to a file and to a
/// folder) are never listed or followed; the real files beside them are listed.
#[cfg(unix)]
#[test]
fn s2_links_outside_mods_are_never_listed_or_followed() {
    let root = scratch("s2");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let outside = root.join("outside");
    write(&outside.join("secret.txt"), "not the pack's");
    std::os::unix::fs::symlink(&outside, src.join("top-dir-link")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), src.join("top-file-link.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, src.join("alternates/dir-link")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), src.join("alternates/file-link.png")).unwrap();
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).unwrap();
    let manifest = read_json(&slus.join("madden09deluxe-0-6-1").join(MODS_MANIFEST_FILE));
    let paths: Vec<String> = manifest_entries(&manifest).into_iter().map(|e| e.0).collect();
    assert_eq!(
        paths,
        vec![
            "09JSGME.exe",
            "JSGME README.txt",
            "MODS/Some Mod/replacements/- 1 2 user-customs/m.png",
            "Memcard and Max files for MODS/card.ps2",
            "alternates/alt.png",
        ],
        "a link was listed or followed"
    );
    let _ = fs::remove_dir_all(&root);
}

/// s3: the manifest never lists this app's own records at the top of the side folder, in any
/// letter case (nor their temporary files); a `.pack-` name deeper down is the pack's, listed.
#[test]
fn s3_the_record_never_lists_the_records_in_any_case() {
    let root = scratch("s3");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let side = slus.join("madden09deluxe-0-6-1");
    for name in [MARKER_FILE, ".PACK-MODS-MANIFEST.JSON.tmp", ".Pack-anything"] {
        write(&side.join(name), "{}");
    }
    write(&side.join("alternates/.pack-note.txt"), "abc");
    write(&side.join("MODS/Team/t.png"), "T");
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let m = mods_manifest(&slus, &marker(f)).unwrap();
    assert_eq!(m.schema, "mdl.ps2.pack-mods-manifest.v2");
    assert_eq!(m.files.iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), ["MODS/Team/t.png", "alternates/.pack-note.txt"]);
    let _ = fs::remove_dir_all(&root);
}

/// s4: a file outside MODS the manifest cannot read makes the install fail, and the undo gives
/// back the whole checkout: no side folder is left with a record that misses a file.
#[cfg(unix)]
#[test]
fn s4_an_unreadable_file_outside_mods_undoes_the_install() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("s4");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let locked = src.join("Memcard and Max files for MODS/card.ps2");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&locked).is_ok() {
        // Run as root: the file is readable anyway, so this cannot be shown here.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
        let _ = fs::remove_dir_all(&root);
        return;
    }
    let before = count_files(&src);
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f));
    let back = count_files(&src);
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));
    assert!(r.is_err(), "installed with a file the record could not read: {:?}", r);
    assert_eq!((before, back), (CHECKOUT.len(), CHECKOUT.len()), "the checkout did not get its files back");
    assert!(nothing_placed(&slus), "something was placed: {:?}", files_under(&slus));
    let _ = fs::remove_dir_all(&root);
}

// --- the pack folder's record (REMAINING 2.14, 2026-12-10) ----------------------------
// These name the record and its schema literally, so they compile against c508f7e and fail there
// (p4 held there and is kept as a regression test).

/// p1: the install writes `.pack-folder-manifest.json` beside the install record, listing every
/// file it put in the pack folder (user-customs too), with its size and sha256, sorted; the
/// commit and version are the install record's; no temporary file is left.
#[test]
fn p1_the_record_lists_every_file_the_install_put_in_the_pack_folder() {
    let root = scratch("p1");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    write(&src.join("replacements/teams/deep/abc.txt"), "abc");
    write(&src.join("replacements/empty.dat"), "");
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let pack = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).unwrap();
    let side = slus.join("madden09deluxe-0-6-1");
    let manifest = read_json(&side.join(".pack-folder-manifest.json"));
    assert_eq!(manifest["schema"], "mdl.ps2.pack-folder-manifest.v1");
    assert_eq!(manifest["base"], "madden09deluxe-0-6-1");
    assert_eq!(manifest["commit"], "0a171c87a3c926986e335d232d46bd11938a7077");
    assert_eq!(manifest["version"], "0.6.1-beta");
    let entries = manifest_entries(&manifest);
    let paths: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
    // Measured apart from the code: every file under the pack folder, sorted.
    let expected: Vec<String> = files_under(&pack).into_iter().collect();
    assert_eq!(paths, expected);
    assert!(paths.contains(&"- 1 2 user-customs/readme.txt".to_string()), "{:?}", paths);
    let abc = entries.iter().find(|e| e.0 == "teams/deep/abc.txt").expect("a deep file");
    assert_eq!((abc.1, abc.2.as_str()), (3, SHA256_ABC));
    let empty = entries.iter().find(|e| e.0 == "empty.dat").expect("an empty file");
    assert_eq!((empty.1, empty.2.as_str()), (0, SHA256_EMPTY));
    for (path, size, _) in &entries {
        assert_eq!(fs::metadata(pack.join(path)).unwrap().len(), *size, "{}", path);
    }
    assert!(!side.join(".pack-folder-manifest.json.tmp").exists());
    // The side folder's own record is unchanged in kind: v2, no pack folder paths in it.
    let mods = read_json(&side.join(MODS_MANIFEST_FILE));
    assert_eq!(mods["schema"], "mdl.ps2.pack-mods-manifest.v2");
    assert!(!manifest_entries(&mods).iter().any(|e| e.0.starts_with("teams/")));
    let _ = fs::remove_dir_all(&root);
}

/// p2: a link in the pack folder (to a file and to a folder outside) and a name that is not text
/// are never listed; nothing is listed through the folder link.
#[cfg(unix)]
#[test]
fn p2_links_and_non_text_names_in_the_pack_folder_are_never_listed() {
    use std::os::unix::ffi::OsStrExt;
    let root = scratch("p2");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let outside = root.join("outside");
    write(&outside.join("o.png"), "OUT");
    std::os::unix::fs::symlink(outside.join("o.png"), src.join("replacements/teams/link.png")).unwrap();
    std::os::unix::fs::symlink(&outside, src.join("replacements/linked-dir")).unwrap();
    fs::write(src.join("replacements/teams").join(std::ffi::OsStr::from_bytes(b"bad\xffname.png")), "ODD").unwrap();
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).unwrap();
    let manifest = read_json(&slus.join("madden09deluxe-0-6-1/.pack-folder-manifest.json"));
    let paths: Vec<String> = manifest_entries(&manifest).into_iter().map(|e| e.0).collect();
    assert_eq!(paths, vec!["- 1 2 user-customs/readme.txt", "teams/a.png", "teams/b.png"]);
    let _ = fs::remove_dir_all(&root);
}

/// p3: the pack folder's record cannot be written (a file in the pack's replacements/ cannot be
/// read): the install fails and every entry it placed goes back.
#[cfg(unix)]
#[test]
fn p3_a_failed_pack_folder_record_leaves_nothing_placed() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("p3");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    let locked = src.join("replacements/teams/locked.png");
    write(&locked, "x");
    let before = files_under(&src);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(fs::read(&locked).is_err(), "fixture: needs a user that cannot read a mode-000 file");
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let r = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f));
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));
    let placed = slus.join("replacements").join(f).join("teams/locked.png");
    let _ = fs::set_permissions(&placed, fs::Permissions::from_mode(0o644));
    assert!(r.is_err(), "the install succeeded without the pack folder's record: {:?}", r);
    assert!(nothing_placed(&slus), "placed entries were left: {:?}", files_under(&slus));
    assert_eq!(files_under(&src), before, "the download did not get its entries back");
    let _ = fs::remove_dir_all(&root);
}

/// p4: a pack that ships the pack folder's record name at its top (any case) is refused before
/// anything moves.
#[test]
fn p4_a_pack_that_ships_the_pack_folder_record_is_refused() {
    for (n, shipped) in [".pack-folder-manifest.json", ".PACK-FOLDER-MANIFEST.JSON"].into_iter().enumerate() {
        let root = scratch(&format!("p4-{}", n));
        let slus = root.join("textures").join(SLUS_FOLDER);
        let src = checkout(&root);
        write(&src.join(shipped), "{}");
        let f = "madden09deluxe-0-6-1--v0.6.1-beta";
        let err = place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).expect_err(shipped);
        assert!(err.contains(shipped), "{}: {}", shipped, err);
        assert!(nothing_placed(&slus), "{}: something was placed", shipped);
        let _ = fs::remove_dir_all(&root);
    }
}

/// p5 (the blind check's finding 1, 2026-12-10): a file put into the pack folder while the
/// install runs, the moment the folder appears, is never in the pack folder's record: the record
/// is built from the download before it moves, so a launcher never deletes that file as the
/// team's. A second thread writes it as soon as the pack folder exists.
#[test]
fn p5_a_file_put_in_the_pack_folder_during_the_install_is_never_recorded() {
    let root = scratch("p5");
    let slus = root.join("textures").join(SLUS_FOLDER);
    let src = checkout(&root);
    // Enough files that the record takes a while to build.
    for i in 0..2000 {
        write(&src.join(format!("replacements/teams/bulk/{:04}.png", i)), &"x".repeat(4096));
    }
    let f = "madden09deluxe-0-6-1--v0.6.1-beta";
    let dest = slus.join("replacements").join(f);
    let d = dest.clone();
    let racer = std::thread::spawn(move || {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while std::time::Instant::now() < end {
            if d.is_dir() && fs::write(d.join("race-dropped.png"), "PLAYER").is_ok() {
                return true;
            }
            std::thread::yield_now();
        }
        false
    });
    place_pack(&src, &slus, "madden09deluxe-0-6-1", f, &marker(f)).unwrap();
    assert!(racer.join().unwrap(), "fixture: the racer never saw the pack folder");
    let manifest = read_json(&slus.join("madden09deluxe-0-6-1/.pack-folder-manifest.json"));
    let paths: Vec<String> = manifest_entries(&manifest).into_iter().map(|e| e.0).collect();
    assert!(!paths.contains(&"race-dropped.png".to_string()), "the racing file was recorded as the team's");
    assert_eq!(paths.len(), 2003, "every file of the download is listed");
    assert_eq!(fs::read_to_string(dest.join("race-dropped.png")).unwrap(), "PLAYER");
    let _ = fs::remove_dir_all(&root);
}

// --- a pack folder on another drive ---------------------------------------------------

/// What the system answers a rename with when the two paths are on different drives.
fn another_drive(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(if cfg!(windows) { 17 } else { 18 }))
}

#[test]
fn a_move_the_system_refuses_for_another_drive_is_made_by_a_checked_copy() {
    let root = scratch("across");
    let from = root.join("download").join("replacements");
    write(&from.join("general/a.png"), "a");
    write(&from.join("general/deep/b.png"), "bb");
    write(&from.join("teams/c.png"), "ccc");
    let to = root.join("card").join("replacements").join("pack--v1");
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    // What an earlier copy that never finished left under the hidden name.
    write(&to.parent().unwrap().join(format!(".pack--v1{}", COPY_SUFFIX)).join("stale.png"), "stale");

    move_entry_with(&another_drive, &from, &to).unwrap();

    let expected: BTreeSet<String> = ["general/a.png", "general/deep/b.png", "teams/c.png"].iter().map(|s| s.to_string()).collect();
    assert_eq!(files_under(&to), expected);
    assert_eq!(fs::read_to_string(to.join("general/deep/b.png")).unwrap(), "bb");
    assert!(!from.exists(), "the source is removed once the copy is in place");
    let left: Vec<String> = fs::read_dir(to.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["pack--v1"], "no hidden copy is left");

    // One file moves the same way, and takes the place of a file already there.
    let (file, over) = (root.join("one.png"), root.join("card").join("one.png"));
    write(&file, "new");
    write(&over, "old");
    move_entry_with(&another_drive, &file, &over).unwrap();
    assert_eq!(fs::read_to_string(&over).unwrap(), "new");
    assert!(!file.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_copy_to_another_drive_that_fails_leaves_the_source_and_no_partial_copy() {
    let root = scratch("across-fails");
    let from = root.join("download").join("replacements");
    write(&from.join("general/a.png"), "a");
    write(&from.join("teams/c.png"), "ccc");
    // The target is a folder that already holds something: the copy cannot be put in place.
    let to = root.join("card").join("pack--v1");
    write(&to.join("players.png"), "the player's");

    assert!(move_entry_with(&another_drive, &from, &to).is_err());

    assert_eq!(files_under(&from).len(), 2, "the source is as it was");
    assert_eq!(fs::read_to_string(to.join("players.png")).unwrap(), "the player's");
    let left: Vec<String> = fs::read_dir(root.join("card")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["pack--v1"], "the partial copy is removed");

    // Any other refusal is passed on as it is, and nothing is copied.
    let denied = |_: &Path, _: &Path| -> std::io::Result<()> { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) };
    let fresh = root.join("card").join("fresh--v1");
    let e = move_entry_with(&denied, &from, &fresh).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!fresh.exists());
    assert_eq!(files_under(&from).len(), 2);
    let _ = fs::remove_dir_all(&root);
}

/// A source that cannot be removed once its copy is in place: the move has succeeded all the
/// same, and what is left of the source loses the entry's name.
#[cfg(unix)]
#[test]
fn a_source_that_cannot_be_removed_after_the_copy_does_not_undo_the_move() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("across-kept");
    let from = root.join("download").join("replacements");
    write(&from.join("general/a.png"), "a");
    write(&from.join("locked/b.png"), "bb");
    // Nothing can be removed from a folder that may not be written.
    fs::set_permissions(from.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();
    let to = root.join("card").join("pack--v1");
    fs::create_dir_all(to.parent().unwrap()).unwrap();

    let moved = move_entry_with(&another_drive, &from, &to);
    let hidden = from.with_file_name(format!(".replacements{}", LEFTOVER_SUFFIX));
    for dir in [hidden.join("locked"), from.join("locked")] {
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
    }
    moved.unwrap();

    let expected: BTreeSet<String> = ["general/a.png", "locked/b.png"].iter().map(|s| s.to_string()).collect();
    assert_eq!(files_under(&to), expected, "the copy is complete and in place");
    assert!(!from.exists(), "what is left of the source no longer has the entry's name");
    assert_eq!(fs::read_to_string(hidden.join("locked/b.png")).unwrap(), "bb", "it is kept under a hidden name");
    let _ = fs::remove_dir_all(&root);
}

/// With PACK_TEST_OTHER_FS naming a folder on another filesystem than the temporary folder:
/// git's checkout (in the textures folder) is installed into a pack folder that is a link to
/// that filesystem, the pack is backed up across, and installed again.
#[cfg(unix)]
#[test]
fn a_checkout_installs_into_a_pack_folder_linked_to_another_filesystem() {
    use std::os::unix::fs::MetadataExt;
    let Some(other) = std::env::var_os("PACK_TEST_OTHER_FS") else {
        eprintln!("SKIPPED: PACK_TEST_OTHER_FS names no folder on another filesystem");
        return;
    };
    let other = PathBuf::from(other).join(format!("pack-target-{}", std::process::id()));
    let _ = fs::remove_dir_all(&other);
    fs::create_dir_all(&other).unwrap();
    let root = scratch("otherfs");
    let (here, there) = (fs::metadata(&root).unwrap().dev(), fs::metadata(&other).unwrap().dev());
    assert_ne!(here, there, "PACK_TEST_OTHER_FS must be another filesystem");
    let (base, folder) = ("madden09deluxe-0-6-1", "madden09deluxe-0-6-1--v0.6.1-beta");

    // The whole pack folder is a link: both the pack and its other files cross.
    let textures = root.join("textures");
    fs::create_dir_all(&textures).unwrap();
    fs::create_dir_all(other.join("SLUS")).unwrap();
    std::os::unix::fs::symlink(other.join("SLUS"), textures.join(SLUS_FOLDER)).unwrap();
    let slus = textures.join(SLUS_FOLDER);
    let src = checkout(&root.join("first"));
    let placed = place_pack(&src, &slus, base, folder, &marker(folder)).unwrap();
    assert_eq!(fs::metadata(&placed).unwrap().dev(), there);
    assert_eq!(fs::read_to_string(placed.join("teams/a.png")).unwrap(), "replacements/teams/a.png");
    assert_eq!(fs::read_to_string(slus.join(base).join("alternates/alt.png")).unwrap(), "alternates/alt.png");
    assert!(!src.join("replacements").exists() && !src.join("alternates").exists(), "the checkout was moved, not copied");
    assert!(read_marker(&slus, base).is_some());

    // Only replacements is a link: the pack crosses, the backup brings it back across.
    let slus2 = root.join("textures2").join(SLUS_FOLDER);
    fs::create_dir_all(&slus2).unwrap();
    fs::create_dir_all(other.join("repl")).unwrap();
    std::os::unix::fs::symlink(other.join("repl"), slus2.join(REPLACEMENTS)).unwrap();
    let src = checkout(&root.join("second"));
    let placed = place_pack(&src, &slus2, base, folder, &marker(folder)).unwrap();
    assert_eq!(fs::metadata(&placed).unwrap().dev(), there);
    assert_eq!(fs::metadata(slus2.join(base).join("alternates/alt.png")).unwrap().dev(), here);
    let backup = backup_pack(&root.join("textures2"), base).unwrap();
    let kept = slus2.join(&backup).join(REPLACEMENTS).join(folder).join("teams/a.png");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "replacements/teams/a.png");
    assert_eq!(fs::metadata(&kept).unwrap().dev(), here);
    assert!(find_pack_folders(&slus2.join(REPLACEMENTS), base).is_empty());

    // A checkout with a folder nothing can be removed from: the install still finishes, with
    // its records, and the checkout's leftover is not taken for a pack.
    use std::os::unix::fs::PermissionsExt;
    let slus3 = root.join("textures3").join(SLUS_FOLDER);
    fs::create_dir_all(&slus3).unwrap();
    fs::create_dir_all(other.join("repl3")).unwrap();
    std::os::unix::fs::symlink(other.join("repl3"), slus3.join(REPLACEMENTS)).unwrap();
    let src = checkout(&root.join("third"));
    fs::set_permissions(src.join("replacements/teams"), fs::Permissions::from_mode(0o555)).unwrap();
    let placed = place_pack(&src, &slus3, base, folder, &marker(folder));
    for dir in [src.join("replacements/teams"), src.join(format!(".replacements{}", LEFTOVER_SUFFIX)).join("teams")] {
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o755));
    }
    let placed = placed.unwrap();
    assert_eq!(fs::read_to_string(placed.join("teams/a.png")).unwrap(), "replacements/teams/a.png");
    assert!(read_marker(&slus3, base).is_some(), "the install's record is written");
    assert_eq!(find_pack_folders(&slus3.join(REPLACEMENTS), base), [folder]);
    assert!(!slus3.join(base).join(format!(".replacements{}", LEFTOVER_SUFFIX)).exists(), "the leftover did not move with the other files");
    eprintln!("RAN: two filesystems (place and back up)");
    let _ = fs::remove_dir_all(&other);
    let _ = fs::remove_dir_all(&root);
}
