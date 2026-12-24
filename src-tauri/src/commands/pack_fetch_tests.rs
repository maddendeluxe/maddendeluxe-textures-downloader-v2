// Tests for the file-by-file download (pack_fetch.rs). No test reaches the network: a small
// web server on this machine answers as GitHub does.
use super::*;
use crate::commands::pack_target::{delete_pack, pack_exists, place_pack, PackMarker};
use crate::config::SLUS_FOLDER;
use std::collections::BTreeSet;
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const COMMIT: &str = "1111111111111111111111111111111111111111";
const DATE: &str = "2026-12-14T20:25:20Z";
const BASE: &str = "madden09deluxe-0-7";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pack-fetch-{}-{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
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

/// A pack in the shape of the real one: a name with a space and a `#`, two contents shipped
/// twice, a file larger than one network read.
fn pack() -> Vec<(String, Vec<u8>)> {
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    [
        ("09JSGME.exe", b"MZ-jsgme".to_vec()),
        ("JSGME README.txt", b"read me\n".to_vec()),
        ("MODS/Some Mod/replacements/m.png", b"png-b".to_vec()),
        ("Memcard and Max files for MODS/card.ps2", b"card".to_vec()),
        ("alternates/alt.png", b"png-alt".to_vec()),
        ("replacements/general/a.png", b"png-a".to_vec()),
        ("replacements/general/sub dir/b#1.png", b"png-b".to_vec()),
        ("replacements/general/big.png", big),
        ("replacements/teams/c.png", b"png-a".to_vec()),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.to_string(), bytes))
    .collect()
}

type Answer = Option<(u16, Vec<u8>)>;
/// In place of a status: the server closes the connection without an answer.
const DROP: u16 = 0;
/// In place of a status: the server answers 200, promises more bytes than it sends, and closes.
const CUT: u16 = 1;
/// (the request's path with its query, how often it has been asked for) -> an answer that
/// replaces the server's own, or None.
type Tamper = Arc<dyn Fn(&str, usize) -> Answer + Send + Sync>;

struct Fake {
    base: String,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

impl Fake {
    fn source(&self) -> Source {
        Source {
            api_base: format!("{}/api", self.base),
            raw_base: format!("{}/raw", self.base),
            token: None,
            retry_wait: Duration::from_millis(1),
        }
    }

    /// How often one file of the pack was asked for.
    fn asked(&self, path: &str) -> usize {
        *self.hits.lock().unwrap().get(&format!("/raw/{}/{}/{}", COMMIT, SPARSE_PATH, path)).unwrap_or(&0)
    }

    fn files_asked(&self) -> usize {
        self.hits.lock().unwrap().iter().filter(|(path, _)| path.starts_with("/raw/")).map(|(_, n)| *n).sum()
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let digits = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(value) = digits.and_then(|d| u8::from_str_radix(d, 16).ok()) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn blob(path: &str, bytes: &[u8]) -> serde_json::Value {
    serde_json::json!({ "path": path, "mode": "100644", "type": "blob", "sha": git_blob_id(bytes), "size": bytes.len() })
}

/// A folder of the pack as GitHub lists it: everything under it, or its own entries only.
fn tree_of(files: &[(String, Vec<u8>)], dir: &str, recursive: bool) -> serde_json::Value {
    let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir) };
    let mut entries = Vec::new();
    let mut folders = BTreeSet::new();
    for (path, bytes) in files {
        let Some(rest) = path.strip_prefix(&prefix) else { continue };
        match rest.split_once('/') {
            Some((folder, _)) if !recursive => {
                if folders.insert(folder.to_string()) {
                    entries.push(serde_json::json!({ "path": folder, "mode": "040000", "type": "tree", "sha": format!("dir:{}{}", prefix, folder) }));
                }
            }
            Some((folder, _)) => {
                if folders.insert(folder.to_string()) {
                    entries.push(serde_json::json!({ "path": folder, "mode": "040000", "type": "tree", "sha": format!("dir:{}{}", prefix, folder) }));
                }
                entries.push(blob(rest, bytes));
            }
            None => entries.push(blob(rest, bytes)),
        }
    }
    serde_json::json!({ "sha": "x", "tree": entries, "truncated": false })
}

/// What GitHub answers for this pack.
fn github(files: &[(String, Vec<u8>)], request: &str) -> (u16, Vec<u8>) {
    let json = |value: serde_json::Value| (200, value.to_string().into_bytes());
    let parts: Vec<&str> = SPARSE_PATH.split('/').collect();
    if request == "/api/commits/main" {
        return json(serde_json::json!({ "sha": COMMIT, "commit": { "committer": { "date": DATE }, "tree": { "sha": "t0" } } }));
    }
    if let Some(rest) = request.strip_prefix("/api/git/trees/") {
        let (id, recursive) = match rest.strip_suffix("?recursive=1") {
            Some(id) => (id, true),
            None => (rest, false),
        };
        if let Some(depth) = id.strip_prefix('t').and_then(|n| n.parse::<usize>().ok()) {
            if depth < parts.len() {
                let next = if depth + 1 == parts.len() { "dir:".to_string() } else { format!("t{}", depth + 1) };
                return json(serde_json::json!({ "sha": id, "truncated": false, "tree": [
                    { "path": parts[depth], "mode": "040000", "type": "tree", "sha": next },
                    { "path": "README.md", "mode": "100644", "type": "blob", "sha": git_blob_id(b"x"), "size": 1 }
                ] }));
            }
        }
        if let Some(dir) = id.strip_prefix("dir:") {
            return json(tree_of(files, dir, recursive));
        }
    }
    let raw = format!("/raw/{}/{}/", COMMIT, SPARSE_PATH);
    if let Some(path) = request.strip_prefix(&raw) {
        if let Some((_, bytes)) = files.iter().find(|(p, _)| p == path) {
            return (200, bytes.clone());
        }
    }
    (404, b"not found".to_vec())
}

fn serve(files: Vec<(String, Vec<u8>)>, tamper: Tamper) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let seen = hits.clone();
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (files, tamper, seen) = (files.clone(), tamper.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut buffer = [0u8; 2048];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match std::io::Read::read(&mut stream, &mut buffer) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buffer[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let request = percent_decode(text.split_whitespace().nth(1).unwrap_or("/"));
                let nth = {
                    let mut seen = seen.lock().unwrap();
                    let count = seen.entry(request.clone()).or_insert(0);
                    *count += 1;
                    *count
                };
                let (status, body) = tamper(&request, nth).unwrap_or_else(|| github(&files, &request));
                if status == DROP {
                    return;
                }
                let (status, promised) = if status == CUT { (200, body.len() + 1000) } else { (status, body.len()) };
                let reply = format!("HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", status, promised);
                let _ = stream.write_all(reply.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            });
        }
    });
    Fake { base, hits }
}

fn honest() -> Tamper {
    Arc::new(|_, _| None)
}

fn run<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap().block_on(future)
}

fn quiet() -> ProgressFn {
    Arc::new(|_| {})
}

fn plenty(_: &Path) -> std::io::Result<u64> {
    Ok(u64::MAX)
}

fn download(fake: &Fake, slus: &Path) -> Result<Staged, FetchError> {
    run(download_pack(&fake.source(), "main", slus, BASE, &plenty, quiet()))
}

fn raw_of(path: &str) -> String {
    format!("/raw/{}/{}/{}", COMMIT, SPARSE_PATH, path)
}

fn entry(path: &str, mode: &str, kind: &str) -> TreeEntry {
    TreeEntry { path: path.to_string(), mode: mode.to_string(), kind: kind.to_string(), sha: git_blob_id(b"x"), size: Some(1) }
}

// --- the listing -----------------------------------------------------------------------

#[test]
fn the_listing_reads_every_file_with_its_size_and_git_id() {
    let fake = serve(pack(), honest());
    let listing = run(async { list_pack(&Client::new(), &fake.source(), "main").await }).unwrap();
    assert_eq!(listing.commit, COMMIT);
    assert_eq!(listing.commit_date, DATE);
    let listed: BTreeSet<String> = listing.files.iter().map(|f| f.path.clone()).collect();
    let shipped: BTreeSet<String> = pack().into_iter().map(|(path, _)| path).collect();
    assert_eq!(listed, shipped);
    for (path, bytes) in pack() {
        let file = listing.files.iter().find(|f| f.path == path).unwrap();
        assert_eq!((file.size, file.sha.as_str()), (bytes.len() as u64, git_blob_id(&bytes).as_str()), "{}", path);
    }
    assert_eq!(fake.files_asked(), 0, "listing downloads no file");
}

#[test]
fn a_listing_github_cut_off_is_read_folder_by_folder() {
    let cut: Tamper = Arc::new(|request, _| {
        (request == "/api/git/trees/dir:?recursive=1").then(|| (200, br#"{"sha":"x","tree":[],"truncated":true}"#.to_vec()))
    });
    let fake = serve(pack(), cut);
    let listing = run(async { list_pack(&Client::new(), &fake.source(), "main").await }).unwrap();
    let listed: BTreeSet<String> = listing.files.iter().map(|f| f.path.clone()).collect();
    let shipped: BTreeSet<String> = pack().into_iter().map(|(path, _)| path).collect();
    assert_eq!(listed, shipped);
}

#[test]
fn a_link_a_submodule_or_an_unsafe_name_is_left_to_git() {
    let plain = vec![entry("replacements/a.png", "100644", "blob"), entry("tool.sh", "100755", "blob")];
    let files = check_listing(plain).unwrap();
    assert_eq!(files.iter().map(|f| (f.path.as_str(), f.exec)).collect::<Vec<_>>(), [("replacements/a.png", false), ("tool.sh", true)]);

    for bad in [
        entry("MODS", "120000", "blob"),
        entry("sub", "160000", "commit"),
        entry("../outside.png", "100644", "blob"),
        entry("a/../../b.png", "100644", "blob"),
        entry("a\\b.png", "100644", "blob"),
        entry("C:evil.png", "100644", "blob"),
        entry("a//b.png", "100644", "blob"),
        entry("", "100644", "blob"),
    ] {
        let name = bad.path.clone();
        assert!(matches!(check_listing(vec![bad]), Err(FetchError::UseGit(_))), "{:?} must be left to git", name);
    }
    // Two names that are one file where letter case does not count.
    let twice = vec![entry("replacements/A.png", "100644", "blob"), entry("replacements/a.png", "100644", "blob")];
    assert!(matches!(check_listing(twice), Err(FetchError::UseGit(_))));
    // Names Windows cannot hold are left to git there and written as they are elsewhere.
    for name in ["a?b.png", "a|b.png", "trailing.", "trailing "] {
        let listed = check_listing(vec![entry(name, "100644", "blob")]);
        if cfg!(windows) {
            assert!(matches!(listed, Err(FetchError::UseGit(_))), "{:?} on Windows", name);
        } else {
            assert!(listed.is_ok(), "{:?} on this system", name);
        }
    }
    // A size the listing does not give, an id that is not one, an empty folder.
    let mut unsized_file = entry("a.png", "100644", "blob");
    unsized_file.size = None;
    assert!(matches!(check_listing(vec![unsized_file]), Err(FetchError::UseGit(_))));
    let mut bad_id = entry("a.png", "100644", "blob");
    bad_id.sha = "zz".to_string();
    assert!(matches!(check_listing(vec![bad_id]), Err(FetchError::UseGit(_))));
    // Each half of the id rule alone: forty characters that are not hex, and hex that is short.
    let mut not_hex = entry("a.png", "100644", "blob");
    not_hex.sha = "z".repeat(40);
    assert!(matches!(check_listing(vec![not_hex]), Err(FetchError::UseGit(_))), "forty non-hex characters");
    let mut short = entry("a.png", "100644", "blob");
    short.sha = "abc123".to_string();
    assert!(matches!(check_listing(vec![short]), Err(FetchError::UseGit(_))), "a short hex id");
    assert!(matches!(check_listing(Vec::new()), Err(FetchError::UseGit(_))));
}

#[test]
fn a_listing_github_refuses_is_left_to_git_before_any_file_is_asked_for() {
    let refused: Tamper = Arc::new(|request, _| (request == "/api/commits/main").then(|| (403, b"rate limit".to_vec())));
    let fake = serve(pack(), refused);
    let slus = scratch("refused").join("SLUS");
    let e = download(&fake, &slus).unwrap_err();
    assert!(matches!(&e, FetchError::UseGit(why) if why.contains("403")), "{:?}", e);
    assert_eq!(fake.files_asked(), 0);
}

// --- the download ----------------------------------------------------------------------

#[test]
fn every_file_is_staged_and_a_content_shipped_twice_is_downloaded_once() {
    let fake = serve(pack(), honest());
    let slus = scratch("staged").join("SLUS");
    let staged = download(&fake, &slus).unwrap();
    assert_eq!((staged.commit.as_str(), staged.commit_date.as_str()), (COMMIT, DATE));
    let shipped: BTreeSet<String> = pack().into_iter().map(|(path, _)| path).collect();
    assert_eq!(files_under(&staged.checkout), shipped);
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    // "png-a" and "png-b" are each shipped twice: 9 files, 7 contents.
    assert_eq!(fake.files_asked(), 7);
    assert_eq!(fake.asked("replacements/general/a.png") + fake.asked("replacements/teams/c.png"), 1);
    assert_eq!(fake.asked("MODS/Some Mod/replacements/m.png") + fake.asked("replacements/general/sub dir/b#1.png"), 1);
    // Nothing is left that is not a file of the pack.
    assert!(files_under(&staged.staging.join(PARTS_DIR)).is_empty());
    assert!(staged.staging.starts_with(fs::canonicalize(slus.join(REPLACEMENTS)).unwrap()));
}

#[test]
fn wrong_bytes_are_asked_for_again_then_refused_and_never_get_the_files_name() {
    let target = raw_of("replacements/general/big.png");
    let wrong: Tamper = Arc::new(move |request, _| (request == target).then(|| (200, vec![7u8; 300_000])));
    let fake = serve(pack(), wrong);
    let slus = scratch("wrong").join("SLUS");
    let e = download(&fake, &slus).unwrap_err();
    assert!(matches!(&e, FetchError::UseGit(why) if why.contains("big.png")), "{:?}", e);
    assert_eq!(fake.asked("replacements/general/big.png"), ATTEMPTS as usize);
    let staging = staging_folder(&slus, BASE).unwrap();
    assert!(!under(&staging.join(FILES_DIR), "replacements/general/big.png").exists());
    let big = pack().into_iter().find(|(path, _)| path.ends_with("big.png")).unwrap().1;
    assert!(!staging.join(PARTS_DIR).join(git_blob_id(&big)).exists(), "the unchecked download is removed");
}

#[test]
fn a_server_error_a_slow_down_and_a_short_file_are_each_asked_for_again() {
    let (error, slow, short) = (raw_of("replacements/general/a.png"), raw_of("alternates/alt.png"), raw_of("replacements/general/big.png"));
    let flaky: Tamper = Arc::new(move |request, nth| {
        if nth > 1 {
            return None;
        }
        if request == error {
            Some((500, b"oops".to_vec()))
        } else if request == slow {
            Some((429, b"slow down".to_vec()))
        } else if request == short {
            Some((200, vec![0u8; 1000]))
        } else {
            None
        }
    });
    let fake = serve(pack(), flaky);
    let slus = scratch("flaky").join("SLUS");
    let staged = download(&fake, &slus).unwrap();
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    assert_eq!(fake.asked("alternates/alt.png"), 2);
    assert_eq!(fake.asked("replacements/general/big.png"), 2);
}

#[test]
fn a_file_kept_in_git_lfs_is_left_to_git() {
    let mut files = pack();
    files.push(("replacements/general/lfs.png".to_string(), b"version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 5\n".to_vec()));
    let fake = serve(files, honest());
    let slus = scratch("lfs").join("SLUS");
    let e = download(&fake, &slus).unwrap_err();
    assert!(matches!(&e, FetchError::UseGit(why) if why.contains("git-lfs")), "{:?}", e);
    assert_eq!(fake.asked("replacements/general/lfs.png"), 1, "no second try changes this");
}

#[test]
fn a_second_run_asks_only_for_what_is_missing_or_damaged() {
    let broken = Arc::new(AtomicBool::new(true));
    let (flag, target) = (broken.clone(), raw_of("alternates/alt.png"));
    let outage: Tamper = Arc::new(move |request, _| (flag.load(Ordering::SeqCst) && request == target).then(|| (500, b"down".to_vec())));
    let fake = serve(pack(), outage);
    let slus = scratch("resume").join("SLUS");
    // The file that cannot be had is given up after a good second, long after every other
    // file is staged.
    let patient = Source { retry_wait: Duration::from_millis(100), ..fake.source() };
    assert!(matches!(run(download_pack(&patient, "main", &slus, BASE, &plenty, quiet())), Err(FetchError::UseGit(_))));
    let files_dir = staging_folder(&slus, BASE).unwrap().join(FILES_DIR);
    let big = under(&files_dir, "replacements/general/big.png");
    assert!(big.is_file(), "the first run staged what it could");
    let asked_before = fake.asked("replacements/general/big.png");
    assert_eq!(asked_before, 1);

    // Between the runs: one staged file is damaged without changing its size, one is cut
    // short, and something that is not the pack's appears.
    let exe = under(&files_dir, "09JSGME.exe");
    assert!(exe.is_file());
    fs::write(&exe, b"XX-jsgme").unwrap();
    let card = under(&files_dir, "Memcard and Max files for MODS/card.ps2");
    assert!(card.is_file());
    fs::write(&card, b"ca").unwrap();
    fs::write(files_dir.join("stray.txt"), b"not the pack's").unwrap();

    broken.store(false, Ordering::SeqCst);
    // The second run's counts go on from what was kept, to the same total a fresh run has.
    let steps = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = steps.clone();
    let record: ProgressFn = Arc::new(move |s| seen.lock().unwrap().push(s));
    let staged = run(download_pack(&fake.source(), "main", &slus, BASE, &plenty, record)).unwrap();
    let counts: Vec<(usize, usize)> = steps
        .lock()
        .unwrap()
        .iter()
        .filter_map(|s| match s {
            Step::Downloading { done_files, total_files, .. } => Some((*done_files, *total_files)),
            _ => None,
        })
        .collect();
    let bytes: Vec<(u64, u64)> = steps
        .lock()
        .unwrap()
        .iter()
        .filter_map(|s| match s {
            Step::Downloading { done_bytes, total_bytes, .. } => Some((*done_bytes, *total_bytes)),
            _ => None,
        })
        .collect();

    let (fresh_total, fresh_bytes) = {
        let fresh = serve(pack(), honest());
        let fresh_slus = scratch("resume-fresh").join("SLUS");
        let fresh_steps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fresh_seen = fresh_steps.clone();
        let fresh_record: ProgressFn = Arc::new(move |s| fresh_seen.lock().unwrap().push(s));
        run(download_pack(&fresh.source(), "main", &fresh_slus, BASE, &plenty, fresh_record)).unwrap();
        let total = fresh_steps.lock().unwrap().iter().find_map(|s| match s {
            Step::Downloading { total_files, total_bytes, done_files: 0, .. } => Some((*total_files, *total_bytes)),
            _ => None,
        });
        total.unwrap()
    };
    assert!(bytes[0].0 > 0, "the bytes also start from what was kept: {bytes:?}");
    assert_eq!(bytes[0].1, fresh_bytes, "the byte total is a fresh download's");
    assert_eq!(*bytes.last().unwrap(), (fresh_bytes, fresh_bytes), "and the bytes end at it");
    let (first_done, first_total) = counts[0];
    assert!(first_done > 0, "the second run starts from what the first one kept, not from 0: {counts:?}");
    assert_eq!(first_total, fresh_total, "and counts to the same total a fresh download has");
    assert_eq!(counts.last().unwrap().0, first_total, "it ends at the total");
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    assert!(!staged.checkout.join("stray.txt").exists());
    assert_eq!(fake.asked("replacements/general/big.png"), asked_before, "a file that was checked is not asked for again");
    assert_eq!(fake.asked("09JSGME.exe"), 2, "a damaged file is");
    assert_eq!(fake.asked("Memcard and Max files for MODS/card.ps2"), 2, "a short file is");
}

#[test]
fn too_little_room_is_refused_before_any_file_is_asked_for() {
    let fake = serve(pack(), honest());
    let slus = scratch("room").join("SLUS");
    let tight = |_: &Path| -> std::io::Result<u64> { Ok(1000) };
    let e = run(download_pack(&fake.source(), "main", &slus, BASE, &tight, quiet())).unwrap_err();
    assert!(matches!(&e, FetchError::Failed(why) if why.contains("Not enough room")), "{:?}", e);
    assert_eq!(fake.files_asked(), 0);

    // The check counts what is still to be written, and a system that will not say how much
    // is free does not stop the download.
    let staging = Path::new("/x");
    assert!(check_room(staging, 0, Ok(ROOM_MARGIN)).is_ok());
    assert!(check_room(staging, 1, Ok(ROOM_MARGIN)).is_err());
    // The margin itself: 256 MiB beyond the pack.
    assert!(check_room(staging, 1000, Ok(1000 + 256 * 1024 * 1024)).is_ok());
    assert!(check_room(staging, 1000, Ok(1000 + 256 * 1024 * 1024 - 1)).is_err());
    assert!(check_room(staging, u64::MAX, Err(std::io::Error::new(std::io::ErrorKind::Other, "unknown"))).is_ok());
}

#[test]
fn the_plan_counts_the_bytes_still_to_write() {
    let dir = scratch("plan-bytes").join("files");
    let f = |path: &str, bytes: &[u8]| PackFile { path: path.to_string(), size: bytes.len() as u64, sha: git_blob_id(bytes), exec: false };
    let files = vec![f("a.png", b"aaaa"), f("b.png", b"bbbbbbbb"), f("c.png", b"aaaa"), f("d.png", b"dd")];
    // Nothing staged: every file is written (c.png as a copy of a.png's content).
    let p = plan(&files, &dir).unwrap();
    assert_eq!(p.to_write, 4 + 8 + 4 + 2);
    assert_eq!(p.fetch.len(), 3);
    assert_eq!(p.copies.len(), 1);
    // b.png staged and whole: only the rest is written.
    fs::write(dir.join("b.png"), b"bbbbbbbb").unwrap();
    let p = plan(&files, &dir).unwrap();
    assert_eq!(p.to_write, 4 + 4 + 2);
}

// --- the same install as git's ----------------------------------------------------------

fn marker(folder: &str) -> PackMarker {
    PackMarker { base: BASE.to_string(), git_ref: "main".to_string(), commit: COMMIT.to_string(), version: "20261214-1111111-main".to_string(), folder: folder.to_string() }
}

#[test]
fn the_download_installs_exactly_what_a_git_checkout_installs() {
    let dir = scratch("same");
    let folder = format!("{}--v20261214-1111111-main", BASE);

    // A sparse checkout, as git leaves it.
    let checkout = dir.join("git").join("checkout");
    for (path, bytes) in pack() {
        let file = under(&checkout, &path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
    let by_git = dir.join("git").join("SLUS");
    place_pack(&checkout, &by_git, BASE, &folder, &marker(&folder)).unwrap();

    let fake = serve(pack(), honest());
    let by_files = dir.join("files").join("SLUS");
    let staged = download(&fake, &by_files).unwrap();
    place_pack(&staged.checkout, &by_files, BASE, &folder, &marker(&folder)).unwrap();
    fs::remove_dir_all(&staged.staging).unwrap();

    let installed = files_under(&by_git);
    assert!(installed.contains(&format!("replacements/{}/general/sub dir/b#1.png", folder)));
    assert!(installed.contains(&format!("{}/MODS/Some Mod/replacements/m.png", BASE)));
    assert_eq!(files_under(&by_files), installed);
    for file in &installed {
        assert_eq!(fs::read(under(&by_files, file)).unwrap(), fs::read(under(&by_git, file)).unwrap(), "{}", file);
    }
}

// --- where the staging folder is --------------------------------------------------------

#[cfg(unix)]
#[test]
fn the_staging_folder_follows_a_link_to_where_the_pack_will_be() {
    let dir = scratch("link");
    // SLUS is a link.
    let (elsewhere, textures) = (dir.join("card").join("SLUS"), dir.join("textures"));
    fs::create_dir_all(&elsewhere).unwrap();
    fs::create_dir_all(&textures).unwrap();
    std::os::unix::fs::symlink(&elsewhere, textures.join("SLUS")).unwrap();
    let staging = staging_folder(&textures.join("SLUS"), BASE).unwrap();
    assert_eq!(staging, fs::canonicalize(&elsewhere).unwrap().join(REPLACEMENTS).join(format!("{}{}", STAGING_PREFIX, BASE)));

    // Only replacements is a link.
    let (card, slus) = (dir.join("card2").join("replacements"), dir.join("textures2").join("SLUS"));
    fs::create_dir_all(&card).unwrap();
    fs::create_dir_all(&slus).unwrap();
    std::os::unix::fs::symlink(&card, slus.join(REPLACEMENTS)).unwrap();
    let staging = staging_folder(&slus, BASE).unwrap();
    assert_eq!(staging, fs::canonicalize(&card).unwrap().join(format!("{}{}", STAGING_PREFIX, BASE)));

    // An install through the first link: the staged files are under the link's target, and
    // what is left of the staging folder afterwards goes with remove_staging.
    let fake = serve(pack(), honest());
    let staged = download(&fake, &textures.join("SLUS")).unwrap();
    assert!(staged.checkout.starts_with(fs::canonicalize(&elsewhere).unwrap()));
    remove_staging(&textures.join("SLUS"), BASE);
    assert!(!staged.staging.exists());
}

/// With PACK_TEST_OTHER_FS naming a folder on another filesystem than the temporary folder:
/// a pack folder linked there is downloaded onto that filesystem and installed, with the
/// whole pack folder and with `replacements` alone on it.
#[cfg(unix)]
#[test]
fn a_pack_folder_on_another_filesystem_is_downloaded_there_and_installed() {
    use std::os::unix::fs::MetadataExt;
    let Some(other) = std::env::var_os("PACK_TEST_OTHER_FS") else {
        eprintln!("SKIPPED: PACK_TEST_OTHER_FS names no folder on another filesystem");
        return;
    };
    let other = PathBuf::from(other).join(format!("pack-fetch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&other);
    fs::create_dir_all(&other).unwrap();
    let dir = scratch("otherfs");
    assert_ne!(fs::metadata(&other).unwrap().dev(), fs::metadata(&dir).unwrap().dev(), "PACK_TEST_OTHER_FS must be another filesystem");
    let folder = format!("{}--v20261214-1111111-main", BASE);

    // The whole pack folder is on the other filesystem.
    let (card, textures) = (other.join("whole").join("SLUS"), dir.join("whole"));
    fs::create_dir_all(&card).unwrap();
    fs::create_dir_all(&textures).unwrap();
    std::os::unix::fs::symlink(&card, textures.join("SLUS")).unwrap();
    let slus = textures.join("SLUS");
    let fake = serve(pack(), honest());
    let staged = download(&fake, &slus).unwrap();
    assert_eq!(fs::metadata(&staged.checkout).unwrap().dev(), fs::metadata(&other).unwrap().dev());
    place_pack(&staged.checkout, &slus, BASE, &folder, &marker(&folder)).unwrap();
    assert_eq!(fs::read(under(&slus, &format!("replacements/{}/general/a.png", folder))).unwrap(), b"png-a");
    assert_eq!(fs::read(under(&slus, &format!("{}/alternates/alt.png", BASE))).unwrap(), b"png-alt");

    // Only replacements is: the pack is staged there, and the other files cross to the pack
    // folder's own filesystem.
    let (card, slus) = (other.join("part").join("replacements"), dir.join("part").join("SLUS"));
    fs::create_dir_all(&card).unwrap();
    fs::create_dir_all(&slus).unwrap();
    std::os::unix::fs::symlink(&card, slus.join(REPLACEMENTS)).unwrap();
    let fake = serve(pack(), honest());
    let staged = download(&fake, &slus).unwrap();
    assert_eq!(fs::metadata(&staged.checkout).unwrap().dev(), fs::metadata(&other).unwrap().dev());
    place_pack(&staged.checkout, &slus, BASE, &folder, &marker(&folder)).unwrap();
    assert_eq!(fs::read(under(&card, &format!("{}/general/big.png", folder))).unwrap().len(), 300_000);
    let side = under(&slus, &format!("{}/MODS/Some Mod/replacements/m.png", BASE));
    assert_eq!(fs::read(&side).unwrap(), b"png-b");
    assert_eq!(fs::metadata(&side).unwrap().dev(), fs::metadata(&dir).unwrap().dev());
    eprintln!("RAN: two filesystems (download)");
    let _ = fs::remove_dir_all(&other);
}

// --- a lost connection, a cut transfer --------------------------------------------------

#[test]
fn a_download_that_loses_its_connection_stops_keeps_what_it_has_and_continues() {
    let down = Arc::new(AtomicBool::new(true));
    let (flag, target) = (down.clone(), raw_of("replacements/general/big.png"));
    let unplugged: Tamper = Arc::new(move |request, _| (flag.load(Ordering::SeqCst) && request == target).then(|| (DROP, Vec::new())));
    let fake = serve(pack(), unplugged);
    let slus = scratch("lost").join("SLUS");
    let patient = Source { retry_wait: Duration::from_millis(100), ..fake.source() };
    let e = run(download_pack(&patient, "main", &slus, BASE, &plenty, quiet())).unwrap_err();
    // Not a job for git: git would not get through either. The player is told to start again.
    assert!(matches!(&e, FetchError::Failed(why) if why.contains("interrupted") && why.contains("big.png")), "{:?}", e);
    assert!(fake.asked("replacements/general/big.png") >= ATTEMPTS as usize);
    let files_dir = staging_folder(&slus, BASE).unwrap().join(FILES_DIR);
    assert_eq!(files_under(&files_dir).len(), 6, "every other content is staged and kept");

    down.store(false, Ordering::SeqCst);
    let staged = download(&fake, &slus).unwrap();
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    assert_eq!(fake.asked("alternates/alt.png"), 1, "what was staged is not asked for again");
}

#[test]
fn a_transfer_cut_off_before_its_end_is_asked_for_again() {
    let target = raw_of("replacements/general/big.png");
    let cut: Tamper = Arc::new(move |request, nth| (nth == 1 && request == target).then(|| (CUT, vec![9u8; 150_000])));
    let fake = serve(pack(), cut);
    let slus = scratch("cut").join("SLUS");
    let staged = download(&fake, &slus).unwrap();
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    assert!(fake.asked("replacements/general/big.png") >= 2);
}

// --- the process is killed --------------------------------------------------------------

/// The install the kill tests start as its own process: the download, then `place_pack`.
/// It does nothing unless the kill tests' variables are set.
#[test]
#[ignore]
fn kill_test_worker() {
    let (Some(base), Some(slus)) = (std::env::var_os("PACK_KILL_BASE"), std::env::var_os("PACK_KILL_SLUS")) else {
        return;
    };
    let (base, slus) = (base.to_string_lossy().into_owned(), PathBuf::from(slus));
    let source = Source { api_base: format!("{}/api", base), raw_base: format!("{}/raw", base), token: None, retry_wait: Duration::from_millis(1) };
    let staged = run(download_pack(&source, "main", &slus, BASE, &plenty, quiet())).unwrap();
    let folder = format!("{}--v20261214-1111111-main", BASE);
    place_pack(&staged.checkout, &slus, BASE, &folder, &marker(&folder)).unwrap();
    let _ = fs::remove_dir_all(&staged.staging);
}

fn start_worker(fake: &Fake, slus: &Path) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "commands::pack_fetch::tests::kill_test_worker", "--ignored", "--nocapture", "--test-threads=1"])
        .env("PACK_KILL_BASE", &fake.base)
        .env("PACK_KILL_SLUS", slus)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

/// Kill the worker as soon as `ready` holds. False if it never held before the worker ended.
fn kill_when(child: &mut std::process::Child, ready: impl Fn() -> bool) -> bool {
    let started = std::time::Instant::now();
    loop {
        if ready() {
            let _ = child.kill();
            let _ = child.wait();
            return true;
        }
        if child.try_wait().unwrap().is_some() || started.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_install_killed_while_listing_or_downloading_continues_on_the_next_start() {
    // Killed while the listing is being read: nothing is on disk.
    let slow_list: Tamper = Arc::new(|request, nth| {
        if request == "/api/commits/main" && nth == 1 {
            std::thread::sleep(Duration::from_secs(3));
        }
        None
    });
    let fake = serve(pack(), slow_list);
    let slus = scratch("kill-listing").join("SLUS");
    let mut worker = start_worker(&fake, &slus);
    assert!(kill_when(&mut worker, || fake.hits.lock().unwrap().contains_key("/api/commits/main")));
    assert_eq!(fake.files_asked(), 0);
    assert!(files_under(&slus).is_empty(), "killed while listing: nothing is on disk");
    let staged = download(&fake, &slus).unwrap();
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }

    // Killed in the middle of the download: what was checked is kept and not asked for again.
    let big = raw_of("replacements/general/big.png");
    let stall: Tamper = Arc::new(move |request, nth| {
        if request == big && nth == 1 {
            std::thread::sleep(Duration::from_secs(5));
        }
        None
    });
    let fake = serve(pack(), stall);
    let slus = scratch("kill-download").join("SLUS");
    fs::create_dir_all(&slus).unwrap();
    let files_dir = staging_folder(&slus, BASE).unwrap().join(FILES_DIR);
    let mut worker = start_worker(&fake, &slus);
    assert!(kill_when(&mut worker, || fake.asked("replacements/general/big.png") == 1 && files_under(&files_dir).len() == 6));
    let kept = files_under(&files_dir);
    assert!(!kept.contains("replacements/general/big.png"), "the file that was on its way has no place yet");
    eprintln!("RAN: killed mid-download; staged {:?}; unchecked {:?}", kept.len(), files_under(&files_dir.parent().unwrap().join(PARTS_DIR)));
    let staged = download(&fake, &slus).unwrap();
    for (path, bytes) in pack() {
        assert_eq!(fs::read(under(&staged.checkout, &path)).unwrap(), bytes, "{}", path);
    }
    assert_eq!(fake.asked("replacements/general/big.png"), 2);
    for path in ["09JSGME.exe", "JSGME README.txt", "Memcard and Max files for MODS/card.ps2", "alternates/alt.png"] {
        assert_eq!(fake.asked(path), 1, "{} was checked before the kill and is not asked for again", path);
    }
    assert!(files_under(&staged.staging.join(PARTS_DIR)).is_empty(), "the unchecked download of the killed run is gone");
}

/// With PACK_TEST_OTHER_FS naming a folder on another filesystem: the install is killed while
/// `place_pack` is moving the pack's other files across (a large one, so that there is time).
/// What is then on disk is an install without its record; the next install is refused until
/// it is deleted, and after the delete an install goes through.
#[cfg(unix)]
#[test]
fn an_install_killed_while_the_pack_is_put_in_place_is_deleted_and_installed_again() {
    let Some(other) = std::env::var_os("PACK_TEST_OTHER_FS") else {
        eprintln!("SKIPPED: PACK_TEST_OTHER_FS names no folder on another filesystem");
        return;
    };
    let folder = format!("{}--v20261214-1111111-main", BASE);
    let mut files = pack();
    files.push(("MODS/Large Mod/replacements/large.bin".to_string(), (0..120_000_000u32).map(|i| (i % 253) as u8).collect()));
    let mut landed_inside = false;
    for attempt in 0..4 {
        let other = PathBuf::from(&other).join(format!("pack-kill-{}-{}", std::process::id(), attempt));
        let _ = fs::remove_dir_all(&other);
        fs::create_dir_all(other.join("replacements")).unwrap();
        let textures = scratch(&format!("kill-place-{}", attempt)).join("textures");
        let slus = textures.join(SLUS_FOLDER);
        fs::create_dir_all(&slus).unwrap();
        std::os::unix::fs::symlink(other.join("replacements"), slus.join(REPLACEMENTS)).unwrap();
        let fake = serve(files.clone(), honest());
        let mut worker = start_worker(&fake, &slus);
        let pack_folder = other.join("replacements").join(&folder);
        assert!(kill_when(&mut worker, || pack_folder.is_dir()), "the worker ended before the pack folder appeared");
        let record = slus.join(BASE).join(".pack-install.json");
        if record.exists() {
            // The kill came after the install had finished; try again.
            let _ = fs::remove_dir_all(&other);
            continue;
        }
        landed_inside = true;
        let side = files_under(&slus.join(BASE));
        eprintln!("RAN: killed while placing (attempt {}): pack folder there, no record, {} file(s) in the side folder: {:?}", attempt, side.len(), side);
        assert!(pack_exists(&textures, BASE), "the next install is refused: something of this pack is there");
        delete_pack(&textures, BASE).unwrap();
        assert!(!pack_exists(&textures, BASE));
        assert!(!staging_folder(&slus, BASE).unwrap().exists(), "the delete takes the staging folder too");
        let staged = download(&fake, &slus).unwrap();
        place_pack(&staged.checkout, &slus, BASE, &folder, &marker(&folder)).unwrap();
        assert!(record.is_file());
        assert_eq!(fs::read(under(&slus, &format!("{}/MODS/Large Mod/replacements/large.bin", BASE))).unwrap().len(), 120_000_000);
        let _ = fs::remove_dir_all(&other);
        break;
    }
    assert!(landed_inside, "no kill landed inside place_pack in four tries");
}
