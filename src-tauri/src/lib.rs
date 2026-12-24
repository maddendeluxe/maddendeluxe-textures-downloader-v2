mod commands;
mod config;

use commands::{
    backup_existing_folder, check_existing_folder, check_git_installed, cleanup_processes,
    delete_existing_folder, get_git_error, start_installation, validate_directory,
    // PenguinScreen2 target
    check_existing_pack, backup_existing_pack, delete_existing_pack, start_pack_installation,
    set_pack_target, get_launch_request, list_pack_tags,
    // State management
    load_state, save_state, set_textures_path, mark_setup_complete,
    update_last_sync_commit, set_initial_setup_done, set_github_token,
    set_sync_disclaimer_acknowledged, set_self_update,
    // Sync
    get_latest_commit, run_sync, check_sync_status,
    run_verification_scan, apply_verification_fixes, run_quick_count_check,
    analyze_full_sync, execute_analyzed_sync,
    // App info
    get_app_version, fetch_installer_data, compare_versions,
    // Opening links in the system browser
    open_external,
    // Debug log (~/textures-downloader-debug.log)
    frontend_log, get_debug_log_path,
};

/// Said by `--help`, so a launcher can tell a build whose Sync runs without a GitHub token from an
/// older one (whose window refused Sync without a token).
pub const SYNC_NEEDS_NO_TOKEN: &str = "Sync needs no GitHub token (one is optional).";

/// What to do before the window toolkit starts, from the command line and whether a display exists.
/// `Some((exit_code, text))`: print `text` (stdout for 0, stderr otherwise) and exit. `None`: open the window.
/// Without this a no-display start died in the toolkit with a Rust panic (exit 101) and no useful sentence.
/// `--help` and `--version` answer on every system: the Madden Deluxe launcher asks `--help` whether this
/// build reads its request, on Windows too (where it used to open the window instead). `has_display` only
/// matters on Linux; elsewhere pass `true`.
fn early_exit(args: &[String], has_display: bool) -> Option<(i32, String)> {
    let name = env!("CARGO_PKG_NAME");
    let version = env!("CARGO_PKG_VERSION");
    if args.iter().skip(1).any(|a| a == "--version" || a == "-V") {
        return Some((0, format!("{name} {version}")));
    }
    if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        return Some((0, format!(
            "{name} {version}\n\nUsage: {name} [--target penguinscreen2 --textures-dir DIR --ref TAG [--pack-base NAME]] [--headless install|sync [--no-self-update]] [--diagnose-open [URL]] [--help] [--version]\n\nOpens a window; it needs a graphical session. With --headless it opens none.\n{SYNC_NEEDS_NO_TOKEN}\n{}", commands::headless::HEADLESS_MARK
        )));
    }
    if !has_display {
        return Some((1, format!("{name}: no display found (DISPLAY and WAYLAND_DISPLAY are not set). Start it from a graphical session.")));
    }
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Everything below is recorded in ~/textures-downloader-debug.log, so a bug report
    // from a machine we cannot reach comes with its own evidence.
    commands::debug_log::start_session(env!("CARGO_PKG_VERSION"));

    // Windows: git must accept the pack's paths past 260 characters (install.rs, long_paths_env).
    commands::install::enable_git_long_paths();

    // A newer copy of this downloader, taken by an earlier headless run, runs instead (self_update.rs).
    if let Some(code) = commands::self_update::hop() {
        std::process::exit(code);
    }

    // `--headless install|sync`: no window, so before anything that needs one (headless.rs).
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(job) = commands::headless::job_in(&args) {
            let code = match job {
                Ok(job) => commands::headless::run(job, &args),
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            };
            std::process::exit(code);
        }
    }

    // A launcher may name the install target on the command line (see pack_target.rs).
    commands::pack_target::read_launch_request();

    // `--help` / `--version` everywhere but Linux (Linux answers them below, with its display check).
    // A Windows release build has no console (windows_subsystem = "windows"), but the launcher reads the
    // answer through the pipe it hands the process, which println! writes to.
    #[cfg(not(target_os = "linux"))]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some((code, text)) = early_exit(&args, true) {
            if code == 0 { println!("{text}"); } else { eprintln!("{text}"); }
            std::process::exit(code);
        }
    }

    // `--diagnose-open [url]`: try every way of opening a link, one after another,
    // without starting the window. Run from a terminal; see open_external.rs.
    #[cfg(target_os = "linux")]
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(at) = args.iter().position(|a| a == "--diagnose-open") {
            let url = args.get(at + 1).cloned().unwrap_or_else(|| "https://github.com/".to_string());
            commands::diagnose_all(&url);
            println!("Log written to {}", commands::debug_log::log_path().display());
            return;
        }
        let has_display = ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()));
        if let Some((code, text)) = early_exit(&args, has_display) {
            if code == 0 { println!("{text}"); } else { eprintln!("{text}"); }
            std::process::exit(code);
        }
        // What this desktop can open links with, recorded before anyone clicks one.
        std::thread::spawn(commands::survey);
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_shell::init())
        .invoke_handler(tauri::generate_handler![
            check_existing_folder,
            backup_existing_folder,
            delete_existing_folder,
            validate_directory,
            check_git_installed,
            get_git_error,
            start_installation,
            // PenguinScreen2 target
            check_existing_pack,
            backup_existing_pack,
            delete_existing_pack,
            start_pack_installation,
            set_pack_target,
            get_launch_request,
            list_pack_tags,
            // State management
            load_state,
            save_state,
            set_textures_path,
            mark_setup_complete,
            update_last_sync_commit,
            set_initial_setup_done,
            set_github_token,
            set_sync_disclaimer_acknowledged,
            set_self_update,
            // Sync
            get_latest_commit,
            run_sync,
            check_sync_status,
            run_verification_scan,
            apply_verification_fixes,
            run_quick_count_check,
            analyze_full_sync,
            execute_analyzed_sync,
            // App info
            get_app_version,
            fetch_installer_data,
            compare_versions,
            // Opening links in the system browser
            open_external,
            // Debug log
            frontend_log,
            get_debug_log_path,
        ])
        .on_window_event(|_window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                // Kill any running git processes when window is closed
                cleanup_processes();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod early_exit_tests {
    use super::early_exit;

    fn a(v: &[&str]) -> Vec<String> { v.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn version_and_help_exit_zero_even_without_a_display() {
        let (c, t) = early_exit(&a(&["x", "--version"]), false).unwrap();
        assert_eq!(c, 0);
        assert!(t.contains(env!("CARGO_PKG_VERSION")));
        assert_eq!(early_exit(&a(&["x", "--help"]), false).unwrap().0, 0);
        assert_eq!(early_exit(&a(&["x", "-h"]), true).unwrap().0, 0);
    }

    #[test]
    fn help_says_it_runs_without_a_window() {
        let (_, t) = early_exit(&a(&["x", "--help"]), false).unwrap();
        assert!(t.contains(crate::commands::headless::HEADLESS_MARK), "{t}");
    }

    #[test]
    fn help_says_sync_needs_no_token() {
        let (_, t) = early_exit(&a(&["x", "--help"]), false).unwrap();
        assert!(t.contains(super::SYNC_NEEDS_NO_TOKEN), "{t}");
        assert!(t.contains("--target penguinscreen2"), "the launcher's older mark stays: {t}");
    }

    #[test]
    fn window_mode_without_a_display_is_one_clear_sentence_and_nonzero() {
        let (c, t) = early_exit(&a(&["x"]), false).unwrap();
        assert_eq!(c, 1);
        assert!(t.contains("no display") && !t.contains('\n'));
        let launch = a(&["x", "--target", "penguinscreen2", "--textures-dir", "/t", "--ref", "main"]);
        assert_eq!(early_exit(&launch, false).unwrap().0, 1);
    }

    #[test]
    fn window_mode_with_a_display_goes_on_to_open_the_window() {
        assert!(early_exit(&a(&["x"]), true).is_none());
    }

    /// The launcher's question on every system: `--help` names the PenguinScreen2 request it reads
    /// (the launcher looks for `--target penguinscreen2`), and the request itself still opens the window.
    #[test]
    fn help_names_the_launcher_request_and_the_request_opens_the_window() {
        let (c, t) = early_exit(&a(&["x", "--help"]), true).unwrap();
        assert_eq!(c, 0);
        assert!(t.contains("--target penguinscreen2"), "{t}");
        let launch = a(&["x", "--target", "penguinscreen2", "--textures-dir", "C:\\t", "--ref", "v0.6.1-beta", "--pack-base", "madden09deluxe-0-6-1"]);
        assert!(early_exit(&launch, true).is_none());
    }
}
