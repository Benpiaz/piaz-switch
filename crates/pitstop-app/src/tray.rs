//! The tray / menu bar item and its native menu, kept as each snapshot has
//! them.

use std::sync::Mutex;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Wry};

use crate::app;
use crate::i18n::Lang;
use crate::links;
use crate::model::{self, MenuLine, Snapshot};
use crate::pacing::Ask;
use crate::settings;
#[cfg(not(target_os = "macos"))]
use crate::tray_look::{self, Look};

const TRAY_ID: &str = "pitstop";

/// macOS colors a template image itself; Windows shows the orange mark.
fn icon() -> Image<'static> {
    let bytes: &[u8] = if cfg!(target_os = "macos") {
        include_bytes!("../icons/tray/tray-template.png")
    } else {
        include_bytes!("../icons/tray/tray.png")
    };
    Image::from_bytes(bytes).expect("the tray icon is a valid PNG")
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon())
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip("Piaz Switch")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| chosen(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}

/// The local time of day for "Updated 23:58", with its day when that isn't
/// the day of `now`.
fn clock(lang: Lang, at: i64, now: i64) -> String {
    use chrono::{Local, TimeZone};
    let local = |secs| Local.timestamp_opt(secs, 0).single();
    match (local(at), local(now)) {
        (Some(at), Some(now)) => lang.time_of(&at, &now),
        _ => String::new(),
    }
}

/// The menu as it was last built: its lines, and the language, which the
/// author's links under them go by.
type MenuShown = (Lang, Vec<MenuLine>);

/// What the tray shows, so that it is touched only to change it: setting a
/// menu anew is slow, and takes away the one that may be open.
struct Shown {
    /// The snapshot it was last brought up to, by its revision.
    revision: u64,
    menu: Option<MenuShown>,
    /// On macOS this holds the title beside the icon too.
    tooltip: Option<String>,
}

impl Shown {
    const NOTHING: Shown = Shown {
        revision: 0,
        menu: None,
        tooltip: None,
    };

    /// Whether the tray needs `menu`, and whether `tooltip`, to be brought up
    /// to the snapshot `revision`; none when it already shows a later one.
    fn needs(&mut self, revision: u64, menu: &MenuShown, tooltip: &str) -> Option<(bool, bool)> {
        if revision < self.revision {
            return None;
        }
        self.revision = revision;
        Some((
            self.menu.as_ref() != Some(menu),
            self.tooltip.as_deref() != Some(tooltip),
        ))
    }
}

/// Only taken on the main thread, one update after another, and never held
/// while the tray is changed.
static SHOWN: Mutex<Shown> = Mutex::new(Shown::NOTHING);

fn shown() -> std::sync::MutexGuard<'static, Shown> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a snapshot has the tray show.
struct Update {
    revision: u64,
    menu: MenuShown,
    #[cfg(target_os = "macos")]
    title: Option<String>,
    /// Elsewhere there is no title beside the icon: the icon shows the level
    /// and the tooltip says the rest.
    #[cfg(not(target_os = "macos"))]
    look: Look,
    tooltip: String,
}

pub fn update(app: &AppHandle, snapshot: &Snapshot, lang: Lang) {
    let clock = |at| clock(lang, at, snapshot.now);
    let mut lines = model::menu(snapshot, lang, &clock);
    if let Some(version) = crate::updates::available(app) {
        lines.splice(
            0..0,
            [
                MenuLine::Action {
                    id: "update".into(),
                    title: lang.update_to(&version),
                    enabled: true,
                },
                MenuLine::Separator,
            ],
        );
    }
    #[cfg(target_os = "macos")]
    let title = model::tray_title(snapshot);
    #[cfg(target_os = "macos")]
    let tooltip = match &title {
        Some(title) => format!("Piaz Switch — {title}"),
        None => "Piaz Switch".to_owned(),
    };
    #[cfg(not(target_os = "macos"))]
    let tooltip = tray_look::tooltip(snapshot, lang);
    let update = Update {
        revision: snapshot.revision,
        menu: (lang, lines),
        #[cfg(target_os = "macos")]
        title,
        #[cfg(not(target_os = "macos"))]
        look: tray_look::look(snapshot),
        tooltip,
    };
    // On the main thread, where the tray is changed anyway: two snapshots
    // shown at once by two threads come one after the other there.
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || show(&handle, update));
    crate::jumplist::update(app, snapshot, lang);
}

/// Bring the tray up to `update`. What can't be set isn't taken for shown, so
/// it is tried again with the next one.
fn show(app: &AppHandle, update: Update) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let needs = shown().needs(update.revision, &update.menu, &update.tooltip);
    let Some((menu, tooltip)) = needs else {
        return;
    };
    if menu {
        let set = set_menu(app, &tray, &update.menu).is_ok();
        shown().menu = set.then_some(update.menu);
    }
    if tooltip {
        #[cfg(target_os = "macos")]
        let set = tray
            .set_title(update.title.as_deref())
            .and_then(|()| tray.set_tooltip(Some(&update.tooltip)));
        #[cfg(not(target_os = "macos"))]
        let set = tray.set_tooltip(Some(&update.tooltip));
        shown().tooltip = set.is_ok().then_some(update.tooltip);
    }
    #[cfg(not(target_os = "macos"))]
    show_look(&tray, update.look);
}

fn set_menu(app: &AppHandle, tray: &TrayIcon, (lang, lines): &MenuShown) -> tauri::Result<()> {
    let menu = build(app, lines)?;
    // The author's links go just above the last separator and Quit.
    let at = lines.len().saturating_sub(2);
    if let Ok(author) = author_menu(app, *lang) {
        let _ = menu.insert(&author, at);
    }
    tray.set_menu(Some(menu))
}

/// The look the icon was last drawn with: it is drawn again only to change.
#[cfg(not(target_os = "macos"))]
static LOOK: Mutex<Option<Look>> = Mutex::new(None);

#[cfg(not(target_os = "macos"))]
fn show_look(tray: &TrayIcon, look: Look) {
    // Decided under the lock, set without it.
    {
        let Ok(mut shown) = LOOK.lock() else {
            return;
        };
        if *shown == Some(look) {
            return;
        }
        *shown = Some(look);
    }
    let base = icon();
    let drawn = tray_look::draw(base.rgba(), base.width(), base.height(), look);
    if tray
        .set_icon(Some(Image::new_owned(drawn, base.width(), base.height())))
        .is_err()
    {
        // Drawn again next time, unless another look came meanwhile.
        if let Ok(mut shown) = LOOK.lock() {
            if *shown == Some(look) {
                *shown = None;
            }
        }
    }
}

fn build(app: &AppHandle, lines: &[MenuLine]) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    for (n, line) in lines.iter().enumerate() {
        match line {
            MenuLine::Heading(text) => menu.append(&MenuItem::with_id(
                app,
                format!("text|{n}"),
                text,
                false,
                None::<&str>,
            )?)?,
            MenuLine::Account { id, title, checked } => menu.append(&CheckMenuItem::with_id(
                app,
                id.as_str(),
                title,
                true,
                *checked,
                None::<&str>,
            )?)?,
            MenuLine::Note(text) => menu.append(&MenuItem::with_id(
                app,
                format!("text|{n}"),
                format!("    {text}"),
                false,
                None::<&str>,
            )?)?,
            MenuLine::Action { id, title, enabled } => menu.append(&MenuItem::with_id(
                app,
                id.as_str(),
                title,
                *enabled,
                None::<&str>,
            )?)?,
            MenuLine::Separator => menu.append(&PredefinedMenuItem::separator(app)?)?,
        }
    }
    Ok(menu)
}

fn author_menu(app: &AppHandle, lang: Lang) -> tauri::Result<Submenu<Wry>> {
    let menu = Submenu::new(app, lang.made_by(links::AUTHOR), true)?;
    for (name, _) in links::LINKS {
        menu.append(&MenuItem::with_id(
            app,
            format!("link|{name}"),
            lang.link(name),
            true,
            None::<&str>,
        )?)?;
    }
    Ok(menu)
}

/// Runs on the UI thread: anything slower than showing a window goes to a
/// thread of its own.
fn chosen(app: &AppHandle, id: &str) {
    let parts: Vec<&str> = id.split('|').collect();
    let owned = app.clone();
    match parts.as_slice() {
        ["use" | "suggest", provider, name] => switch(app, provider, name),
        ["name", provider] => app::open_dialog(app, "name", Some(provider), None),
        ["add"] => app::open_dialog(app, "add", None, None),
        ["update"] => app::open_dialog(app, "update", None, None),
        ["refresh"] => {
            std::thread::spawn(move || app::ask(&owned, Ask::Hand));
        }
        ["open"] => app::show_window(app),
        // Built off the menu's thread: making a window from inside its own
        // event can stall on Windows.
        ["web", provider, name] => {
            if let Ok(pid) = pitstop_core::ProviderId::parse(provider) {
                let name = (*name).to_owned();
                std::thread::spawn(move || {
                    if let Err(error) = crate::webwin::open(&owned, pid, &name) {
                        crate::app::notify(&owned, &error.message, "");
                    }
                });
            }
            return;
        }
        ["link", name] => {
            if let Err(error) = links::open(app, name) {
                link_failed(app, name, &error.message);
            }
            return;
        }
        ["quit"] => {
            std::thread::spawn(move || app::quit(&owned));
            return;
        }
        _ => {}
    }
    // A check item toggles itself when chosen; put the menu back as it is,
    // though its lines haven't changed.
    shown().menu = None;
    let app = app.clone();
    std::thread::spawn(move || app::refresh(&app));
}

/// The tray has no window to show an alert in, so a link that would not
/// open is told in a notification, with the address to open by hand.
fn link_failed(app: &AppHandle, name: &str, error: &str) {
    let lang = Lang::resolve(settings::load(&app::host()).language.as_deref());
    let url = links::url(name).unwrap_or(name);
    app::notify(app, lang.couldnt_open(), &format!("{url}\n{error}"));
}

/// Switch from the menu. Whether the tool holds a login Pitstop does not
/// manage is decided by the switch itself, on the login it reads; if so, the
/// question goes to the window instead, and so does a failure.
fn switch(app: &AppHandle, provider: &str, name: &str) {
    let Ok(pid) = pitstop_core::ProviderId::parse(provider) else {
        return;
    };
    let app = app.clone();
    let name = name.to_owned();
    std::thread::spawn(move || {
        match crate::commands::switch_by_hand(&app, pid, &name, false, false) {
            Ok(asked) if asked.needs_confirmation || asked.needs_restart => {
                app::show_window(&app);
                let _ = app.emit(
                    "open-dialog",
                    serde_json::json!({
                        "kind": if asked.needs_restart { "confirm-restart" } else { "confirm-switch" },
                        "provider": pid.as_str(),
                        "name": name,
                        "label": asked.replaced_label,
                    }),
                );
            }
            Ok(switched) => {
                let _ = app.emit("switched", &switched);
            }
            Err(error) => {
                app::show_window(&app);
                let _ = app.emit(
                    "switch-failed",
                    serde_json::json!({ "name": name, "error": error }),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(note: &str) -> MenuShown {
        (Lang::En, vec![MenuLine::Note(note.into())])
    }

    /// What was needed, taken for shown.
    fn update(
        shown: &mut Shown,
        revision: u64,
        menu: &MenuShown,
        tooltip: &str,
    ) -> Option<(bool, bool)> {
        let needs = shown.needs(revision, menu, tooltip)?;
        if needs.0 {
            shown.menu = Some(menu.clone());
        }
        if needs.1 {
            shown.tooltip = Some(tooltip.into());
        }
        Some(needs)
    }

    #[test]
    fn the_tray_is_touched_only_to_change_it() {
        let mut shown = Shown::NOTHING;
        let first = menu("Updated 12:00");
        assert_eq!(
            update(&mut shown, 1, &first, "work 42%"),
            Some((true, true))
        );
        assert_eq!(
            update(&mut shown, 2, &first, "work 42%"),
            Some((false, false))
        );
        assert_eq!(
            update(&mut shown, 3, &first, "work 43%"),
            Some((false, true))
        );
        let later = menu("Updated 12:03");
        assert_eq!(
            update(&mut shown, 4, &later, "work 43%"),
            Some((true, false))
        );
        // The author's links are worded in the language, not in the lines.
        let vietnamese = (Lang::Vi, later.1.clone());
        assert_eq!(
            update(&mut shown, 5, &vietnamese, "work 43%"),
            Some((true, false))
        );
        // A check item was chosen, which toggles itself.
        shown.menu = None;
        assert_eq!(
            update(&mut shown, 6, &vietnamese, "work 43%"),
            Some((true, false))
        );
    }

    #[test]
    fn a_snapshot_that_comes_late_does_not_undo_a_newer_one() {
        let mut shown = Shown::NOTHING;
        update(&mut shown, 7, &menu("Updated 12:03"), "work 43%");
        let older = menu("Updated 12:00");
        assert_eq!(update(&mut shown, 6, &older, "work 42%"), None);
        assert_eq!(
            update(&mut shown, 7, &older, "work 42%"),
            Some((true, true))
        );
    }
}
