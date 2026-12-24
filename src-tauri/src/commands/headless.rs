//! A run with no window, for a launcher: `--headless install` or `--headless sync`, with the
//! PenguinScreen2 request (`--target penguinscreen2 --textures-dir DIR --ref REF --pack-base NAME`).
//!
//! It runs before the window toolkit starts, so it needs no display. Progress is one JSON line per
//! message on standard output (report.rs); the last line is
//! `{"event":"headless-result","payload":{"ok":true,...}}` or `{..."ok":false,"error":"..."}`,
//! and the exit code is 0 for success, 1 for a failure, 2 for a command line it cannot run.
//!
//! First, as a step of its own, a headless run looks for a newer release of this downloader and
//! takes it if there is one (self_update.rs); a failure there is reported and the run goes on with
//! this copy. Then it installs or syncs, saves the state the window would have saved, and for a
//! sync counts the files as the window's check after a sync does.

use super::pack_target::{parse_launch_args, LaunchRequest};
use super::report::{event_line, print_line, Reporter};
use super::state::{read_state_file, write_state_file, AppState};
use chrono::Utc;
use std::path::PathBuf;

/// Said by `--help`, so a launcher can tell a build that runs without a window from an older one.
pub const HEADLESS_MARK: &str = "Runs without a window for a launcher: --headless install|sync, progress as JSON lines.";

/// What a headless run does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Install,
    Sync,
}

impl Job {
    fn name(self) -> &'static str {
        match self {
            Job::Install => "install",
            Job::Sync => "sync",
        }
    }
}

/// The job `--headless` asks for. `None`: no `--headless` (the window opens). `Some(Err)`: a
/// `--headless` this build cannot run.
pub fn job_in(args: &[String]) -> Option<Result<Job, String>> {
    let at = args.iter().skip(1).position(|a| a == "--headless")? + 1;
    Some(match args.get(at + 1).map(String::as_str) {
        Some("install") => Ok(Job::Install),
        Some("sync") => Ok(Job::Sync),
        other => Err(format!(
            "--headless needs install or sync{}",
            other.map(|o| format!(", not {o:?}")).unwrap_or_default()
        )),
    })
}

/// The request with `--headless` and its job word taken out, for the PenguinScreen2 parser.
fn request_in(args: &[String]) -> Result<LaunchRequest, String> {
    let mut rest: Vec<String> = Vec::with_capacity(args.len());
    let mut skip = 0;
    for a in args {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if a == "--headless" {
            skip = 1;
            continue;
        }
        if a == super::self_update::NO_SELF_UPDATE_FLAG {
            continue;
        }
        rest.push(a.clone());
    }
    parse_launch_args(&rest)?.ok_or_else(|| {
        "--headless needs the PenguinScreen2 request: --target penguinscreen2 --textures-dir DIR --ref REF --pack-base NAME"
            .to_string()
    })
}

/// The window's state file: `<data>/<identifier>/state.json`, where Tauri keeps it.
pub fn state_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(crate::config::IDENTIFIER).join("state.json"))
}

fn result_line(job: Job, outcome: &Result<serde_json::Value, String>) -> String {
    let payload = match outcome {
        Ok(value) => serde_json::json!({ "ok": true, "job": job.name(), "result": value }),
        Err(e) => serde_json::json!({ "ok": false, "job": job.name(), "error": e }),
    };
    event_line("headless-result", &payload)
}

/// After an install: what the window saves (the folder, the target, setup done, the commit).
fn saved_after_install(mut s: AppState, req: &LaunchRequest, commit: &str, now: &str) -> AppState {
    s.textures_path = Some(req.textures_dir.clone());
    s.pack_target = Some(req.pack.clone());
    s.initial_setup_done = true;
    s.last_sync_commit = Some(commit.to_string());
    s.last_sync_timestamp = Some(now.to_string());
    s
}

/// After a sync: the commit the pack is at now (and the folder and target, as the window keeps them).
fn saved_after_sync(mut s: AppState, req: &LaunchRequest, commit: &str, now: &str) -> AppState {
    s.textures_path = Some(req.textures_dir.clone());
    s.pack_target = Some(req.pack.clone());
    s.last_sync_commit = Some(commit.to_string());
    s.last_sync_timestamp = Some(now.to_string());
    s
}

async fn work(job: Job, req: &LaunchRequest, state: Option<&PathBuf>) -> Result<serde_json::Value, String> {
    let saved = state.and_then(|p| read_state_file(p).ok()).unwrap_or_default();
    let token = saved.github_token.clone();
    let out = Reporter::Lines;
    let now = Utc::now().to_rfc3339();
    match job {
        Job::Install => {
            let done = super::install::install_pack(req.textures_dir.clone(), req.pack.clone(), token, &out).await?;
            if let Some(p) = state {
                let _ = write_state_file(p, &saved_after_install(saved, req, &done.commit_sha, &now));
            }
            serde_json::to_value(&done).map_err(|e| e.to_string())
        }
        Job::Sync => {
            let done = super::sync::sync_pack(req.textures_dir.clone(), None, token.clone(), false, Some(req.pack.clone()), &out).await?;
            if let Some(p) = state {
                let _ = write_state_file(p, &saved_after_sync(saved, req, &done.new_commit_sha, &now));
            }
            let counted = super::sync::quick_count_check(req.textures_dir.clone(), token, Some(req.pack.clone()), &out).await;
            Ok(serde_json::json!({
                "sync": serde_json::to_value(&done).map_err(|e| e.to_string())?,
                "count": match counted {
                    Ok(c) => serde_json::to_value(&c).map_err(|e| e.to_string())?,
                    Err(e) => serde_json::json!({ "error": e }),
                },
            }))
        }
    }
}

/// Run `--headless`: the exit code for the process.
pub fn run(job: Job, args: &[String]) -> i32 {
    let req = match request_in(args) {
        Ok(r) => r,
        Err(e) => {
            print_line(&result_line(job, &Err(e)));
            return 2;
        }
    };
    super::debug_log::log_line("headless", &format!("{} {} at {} ({})", job.name(), req.pack.git_ref, req.textures_dir, req.pack.base));
    // A step of its own: a newer release of this downloader, when there is one, does the work.
    if let Some(code) = super::self_update::step(args) {
        return code;
    }
    let state = state_path();
    let outcome = tauri::async_runtime::block_on(work(job, &req, state.as_ref()));
    super::debug_log::log_line("headless", &format!("{} done: {}", job.name(), outcome.as_ref().map(|_| "ok".to_string()).unwrap_or_else(|e| e.clone())));
    print_line(&result_line(job, &outcome));
    if outcome.is_ok() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::pack_target::PackTarget;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_job_word_after_headless_is_read_and_anything_else_refused() {
        assert_eq!(job_in(&a(&["x", "--target", "penguinscreen2"])), None);
        assert_eq!(job_in(&a(&["x", "--headless", "install"])), Some(Ok(Job::Install)));
        assert_eq!(job_in(&a(&["x", "--target", "penguinscreen2", "--headless", "sync"])), Some(Ok(Job::Sync)));
        assert!(matches!(job_in(&a(&["x", "--headless"])), Some(Err(_))));
        assert!(matches!(job_in(&a(&["x", "--headless", "delete"])), Some(Err(_))));
    }

    #[test]
    fn a_run_whose_request_cannot_be_read_ends_with_2() {
        assert_eq!(run(Job::Sync, &a(&["x", "--headless", "sync"])), 2);
        assert_eq!(run(Job::Install, &a(&["x", "--headless", "install", "--target", "penguinscreen2"])), 2);
    }

    #[test]
    fn the_saved_state_is_in_the_window_s_own_file() {
        let p = state_path().expect("a data folder");
        assert!(p.ends_with(std::path::Path::new(crate::config::IDENTIFIER).join("state.json")), "{}", p.display());
        assert_eq!(p.parent().unwrap().parent().unwrap(), dirs::data_dir().unwrap());
    }

    #[test]
    fn the_request_is_read_around_the_headless_words() {
        let r = request_in(&a(&[
            "x", "--headless", "sync", "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "0a171c8", "--pack-base", "madden09deluxe-0-6-1",
        ]))
        .unwrap();
        assert_eq!(r.textures_dir, "/t");
        assert_eq!(r.pack, PackTarget { base: "madden09deluxe-0-6-1".into(), git_ref: "0a171c8".into() });
        assert!(request_in(&a(&["x", "--headless", "sync"])).is_err(), "no request: refused, never a default folder");
        let quiet = request_in(&a(&["x", "--headless", "sync", "--no-self-update", "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "main", "--pack-base", "madden09deluxe-0-7"]));
        assert_eq!(quiet.unwrap().pack.git_ref, "main", "--no-self-update is not part of the request");
    }

    #[test]
    fn the_last_line_says_ok_or_the_error() {
        let ok: serde_json::Value = serde_json::from_str(&result_line(Job::Sync, &Ok(serde_json::json!({"n": 1})))).unwrap();
        assert_eq!(ok["event"], "headless-result");
        assert_eq!(ok["payload"]["ok"], true);
        assert_eq!(ok["payload"]["job"], "sync");
        let bad: serde_json::Value = serde_json::from_str(&result_line(Job::Install, &Err("no room".into()))).unwrap();
        assert_eq!(bad["payload"]["ok"], false);
        assert_eq!(bad["payload"]["error"], "no room");
    }

    #[test]
    fn the_saved_state_is_what_the_window_saves() {
        let req = request_in(&a(&["x", "--headless", "install", "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "main", "--pack-base", "madden09deluxe-0-7"])).unwrap();
        let mut before = AppState::default();
        before.github_token = Some("kept".into());
        before.sync_disclaimer_acknowledged = true;
        let s = saved_after_install(before.clone(), &req, "d30a1d5", "2026-12-22T00:00:00Z");
        assert!(s.initial_setup_done);
        assert_eq!(s.last_sync_commit.as_deref(), Some("d30a1d5"));
        assert_eq!(s.textures_path.as_deref(), Some("/t"));
        assert_eq!(s.pack_target, Some(req.pack.clone()));
        assert_eq!(s.github_token.as_deref(), Some("kept"), "the player's own settings stay");
        assert!(s.sync_disclaimer_acknowledged);
        let t = saved_after_sync(before, &req, "0a171c8", "2026-12-22T00:00:00Z");
        assert_eq!(t.last_sync_commit.as_deref(), Some("0a171c8"));
        assert!(!t.initial_setup_done, "a sync does not mark setup done; the window does that only after an install");
    }
}
