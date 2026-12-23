//! Pitstop: a tray / menu bar app to switch Claude Code and Codex accounts,
//! with a window to manage them. All account work happens in pitstop-core.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cli;
mod commands;
mod duty;
mod i18n;
mod jumplist;
mod links;
mod model;
#[cfg(target_os = "macos")]
mod moved;
mod notified;
mod pacing;
mod readings;
mod renew;
mod settings;
mod signin;
mod spend;
mod telemetry;
mod toast;
mod tracker;
mod tray;
mod tray_look;
mod updates;
mod usage_logs;
mod warm;
mod webwin;
mod welcome;

use tauri::{Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::MacosLauncher;

fn main() {
    // Claude Code's status line and the daily renewal run this program for
    // an answer: they get it, and no window, tray or second instance starts.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = cli::headless(&args) {
        std::process::exit(code);
    }

    let updates::Markers { after, unfinished } = updates::after_update();
    let args: Vec<String> = std::env::args().collect();
    let (hidden, task) = how_to_start(
        after,
        args.iter().any(|a| a == "--hidden"),
        jumplist::task_from(&args),
    );

    let context = tauri::generate_context!();
    jumplist::claim_app_id(&context.config().identifier);

    tauri::Builder::default()
        // First: a second launch only brings the running one's window up, or
        // does the Jump List task it was started for.
        .plugin(tauri_plugin_single_instance::init(
            |app, argv, _cwd| match jumplist::task_from(&argv) {
                Some(task) => jumplist::run(app, task),
                None => app::show_window(app),
            },
        ))
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(app::AppState::default())
        .manage(usage_logs::UsageLogs::default())
        .manage(updates::Updates::default())
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::refresh,
            commands::use_account,
            commands::name_account,
            commands::rename_account,
            commands::forget_account,
            commands::start_sign_in,
            commands::send_sign_in_code,
            commands::cancel_sign_in,
            commands::open_sign_in_page,
            webwin::open_web_window,
            commands::set_language,
            commands::set_theme,
            commands::set_autostart,
            commands::dismiss_tip,
            jumplist::take_pending_dialog,
            jumplist::dialog_opened,
            welcome::get_welcome,
            welcome::set_welcomed,
            welcome::open_taskbar_settings,
            commands::set_automation,
            commands::set_warm_up,
            commands::get_activity,
            commands::run_diagnostics,
            cli::command_line_status,
            cli::set_status_line,
            cli::set_keep_fresh,
            commands::quit,
            usage_logs::usage_report,
            updates::update_status,
            updates::check_for_update,
            updates::update_seen,
            updates::set_check_updates,
            updates::set_auto_update,
            updates::install_update,
            updates::open_releases,
            links::open_link,
            telemetry::telemetry_feature,
        ])
        .setup(move |tauri_app| {
            #[cfg(target_os = "macos")]
            tauri_app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let handle = tauri_app.handle().clone();
            // Before anything is posted: a notification shown earlier reports
            // no click.
            toast::listen(&handle);
            if after == updates::AfterUpdate::Hidden {
                // No window comes up to show it: say so, once.
                let lang = i18n::Lang::resolve(settings::load(&app::host()).language.as_deref());
                toast::post(
                    &handle,
                    &lang.updated_to(env!("CARGO_PKG_VERSION")),
                    lang.updated_why(),
                    None,
                    toast::Act::Open,
                );
            }
            tray::create(&handle)?;
            app::apply_window_theme(&handle, settings::load(&app::host()).theme.as_deref());
            app::take_up_usage(&handle);
            app::refresh(&handle);
            app::start_background(&handle);
            usage_logs::refresh_prices(&handle);
            // An install by itself whose setup didn't take is left to the
            // user in this run, rather than ending it the same way again.
            updates::start(&handle, unfinished);
            #[cfg(target_os = "macos")]
            moved::start(&handle);
            telemetry::start(&handle);
            if !hidden {
                app::show_window(&handle);
            }
            if let Some(task) = task.clone() {
                jumplist::run(&handle, task);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps Pitstop in the tray; an account's web
            // window closes for good.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    app::hide_window(window.app_handle());
                }
            }
        })
        .build(context)
        .expect("error while building Piaz Switch")
        .run(|_handle, _event: RunEvent| {
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen { .. } = _event {
                app::show_window(_handle);
            }
        });
}

/// Whether this start keeps to the tray, and the Jump List task it does.
///
/// Started with the session (`--hidden`): tray only. A Jump List switch
/// keeps to the tray as well. Right after an update the old version
/// decides: the window after an update the user asked for, the tray alone
/// after one that installed by itself. The new version is started with the
/// old one's command line then, so a Jump List task in it was done already
/// and is not done again.
fn how_to_start(
    after: updates::AfterUpdate,
    hidden_flag: bool,
    task: Option<jumplist::Task>,
) -> (bool, Option<jumplist::Task>) {
    match after {
        updates::AfterUpdate::Show => (false, None),
        updates::AfterUpdate::Hidden => (true, None),
        updates::AfterUpdate::None => {
            let switching = matches!(task, Some(jumplist::Task::SwitchTo { .. }));
            (hidden_flag || switching, task)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jumplist::Task;
    use pitstop_core::ProviderId;
    use updates::AfterUpdate;

    fn switch() -> Task {
        Task::SwitchTo {
            provider: ProviderId::ClaudeCode,
            name: "ben2".into(),
        }
    }

    #[test]
    fn an_ordinary_start_follows_its_command_line() {
        assert_eq!(how_to_start(AfterUpdate::None, false, None), (false, None));
        assert_eq!(
            how_to_start(AfterUpdate::None, true, None),
            (true, None),
            "started with the session"
        );
        assert_eq!(
            how_to_start(AfterUpdate::None, false, Some(switch())),
            (true, Some(switch())),
            "a switch keeps to the tray"
        );
        assert_eq!(
            how_to_start(AfterUpdate::None, false, Some(Task::AddAccount)),
            (false, Some(Task::AddAccount))
        );
    }

    #[test]
    fn after_an_update_the_old_command_line_is_not_done_again() {
        for task in [switch(), Task::AddAccount] {
            assert_eq!(
                how_to_start(AfterUpdate::Hidden, false, Some(task.clone())),
                (true, None),
                "{task:?}: installed by itself"
            );
            assert_eq!(
                how_to_start(AfterUpdate::Show, true, Some(task.clone())),
                (false, None),
                "{task:?}: asked for by the user"
            );
        }
        assert_eq!(
            how_to_start(AfterUpdate::Show, true, None),
            (false, None),
            "shown even when started with the session"
        );
        assert_eq!(how_to_start(AfterUpdate::Hidden, false, None), (true, None));
    }
}
