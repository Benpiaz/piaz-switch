//! macOS: what keeps this program's path to run it later, put right after
//! the app moved. Turned on in a copy run from its disk image, opening at
//! login, the daily renewal and Claude Code's status line all point into
//! that image, and stop once it is ejected. The copy in its own place takes
//! them over when it starts. One that points at another copy still there is
//! left alone.

use std::path::Path;

use pitstop_core::claude_settings::{self, StatusLine};
use pitstop_core::schedule;
use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

use crate::{app, cli, updates};

/// Look once, out of the way of the start. What can't be put right now is
/// tried again at the next one; a renewal job launchd won't take now, it loads
/// at the next login.
pub fn start(app: &AppHandle) {
    // A run on a home of its own leaves the real one's as they are.
    if std::env::var_os("PITSTOP_HOME").is_some() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        if let Some(program) = updates::settled_program() {
            take_over(&app, &program);
        }
    });
}

fn take_over(app: &AppHandle, program: &Path) {
    let home = app::real_home();

    // The autostart plugin names its LaunchAgent after the app.
    let login = home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{}.plist", app.package_info().name));
    if agent_outlived(&login) {
        let _ = app.autolaunch().enable();
    }

    // Replacing it ends one that runs now, which could lose the login it is
    // renewing: the presence is ours only when none does.
    if agent_outlived(&schedule::agent_path(&home)) && cli::hold_presence() {
        let _ = schedule::install(&home, program);
    }

    let host = app::host();
    if let StatusLine::Ours(line) = claude_settings::read(&host) {
        if claude_settings::program_of(&line).is_some_and(|p| updates::is_outlived(&p)) {
            let _ = claude_settings::add(&host, &claude_settings::command_for(program));
        }
    }
}

/// Whether the LaunchAgent at `plist` is there and runs a copy that won't be.
fn agent_outlived(plist: &Path) -> bool {
    std::fs::read_to_string(plist)
        .ok()
        .and_then(|text| schedule::agent_program(&text))
        .is_some_and(|program| updates::is_outlived(&program))
}
