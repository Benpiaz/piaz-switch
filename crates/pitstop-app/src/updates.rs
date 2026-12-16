//! Updates: a newer Piaz Switch is looked for in the GitHub release's
//! `latest.json`. An installed copy downloads it in the background and
//! installs it once no window of the app has been open for a minute; when it
//! can't, or that is turned off, the user is told and installs it from the
//! window. The updater checks every download against the public key in
//! tauri.conf.json before it runs, so a file changed on the way, or swapped
//! in the release, is refused.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pitstop_core::Host;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::app::{self, AppState};
use crate::i18n::Lang;
use crate::model::UiError;
use crate::settings;
use crate::toast::{self, Act};

/// The first look waits for the app to settle in; later ones come every six
/// hours. The tick is short so a downloaded update goes in soon after the
/// window closes, and a computer waking from sleep catches up on its looks.
const FIRST_LOOK_AFTER: Duration = Duration::from_secs(30);
const LOOK_EVERY: i64 = 6 * 60 * 60;
/// A look that failed (offline, the release site down) is tried again
/// sooner than a look that worked, but not on every tick.
const RETRY_LOOK_AFTER: i64 = 15 * 60;
const TICK: Duration = Duration::from_secs(30);

/// How long every window must have stayed hidden before an update installs
/// by itself: closing the window to glance at the tray doesn't start one.
const IDLE_FOR: i64 = 60;

/// How often the Install button checks on a download already under way.
const WAIT_STEP: Duration = Duration::from_millis(250);

/// A look that hangs gives up, so later ones still happen; a download gets
/// longer, but not forever, as the dialog waits on it.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Written just before the setup takes over, for the new version to read at
/// start. After an update the user asked for, it opens its window even when
/// the old one was started hidden, at login. Empty, as older versions wrote
/// it.
const SHOW_AFTER_UPDATE: &str = "show-after-update";
/// After one that installed by itself, it stays in the tray and says so.
/// Holds the version installed: a setup that never finished leaves it for
/// the old version, which then starts as usual and leaves that version to
/// the user for the run (see [`Markers::unfinished`]).
const HIDE_AFTER_UPDATE: &str = "hide-after-update";

/// Where a copy that can't replace itself gets the new version by hand.
const RELEASES: &str = "https://github.com/Benpiaz/piaz-switch/releases/latest";

#[derive(Default)]
pub struct Updates(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    found: Option<Update>,
    /// When the last look that worked ended.
    checked_at: Option<i64>,
    /// When the last look started, whether it worked or not.
    tried_at: Option<i64>,
    /// The version a notification went out for: one per version.
    told: Option<String>,
    /// The version the user saw in the window: Check Now found it, the
    /// automatic install was turned on or off while it was on offer, or the
    /// update dialog was opened or used for it. No notification says it is
    /// out then.
    seen: Option<String>,
    installing: bool,
    /// Counts the views handed out, so the window keeps only the latest.
    serial: u64,
    download: Download,
    /// Since when no window of the app has been on screen, as last seen.
    hidden_since: Option<i64>,
    /// The version the run before started installing by itself, whose setup
    /// didn't take once that run had gone. It isn't installed by itself
    /// again in this run: the user hears of it and installs it.
    unfinished: Option<String>,
    /// Where the version found goes when it can't replace the copy that
    /// runs: a Mac bundle in an Applications folder (see [`Place`]). The
    /// updater was aimed there when it looked.
    found_into: Option<PathBuf>,
}

/// Where this run's download of a new version stands.
#[derive(Default)]
enum Download {
    #[default]
    Idle,
    /// Under way.
    Running(String),
    /// Downloaded and its signature checked, kept until it installs.
    Ready(String, Arc<Vec<u8>>),
    /// The download or the install didn't work. Nothing is tried again by
    /// itself before the next look; the user can try from the dialog.
    Failed(Failure),
}

struct Failure {
    version: String,
    error: UiError,
    /// The download, when it worked and the install didn't: trying again
    /// installs it without downloading it again.
    bytes: Option<Arc<Vec<u8>>>,
    /// The attempt was made by itself and nobody waited on it, so nobody saw
    /// it fail.
    by_itself: bool,
}

impl Download {
    fn stage(&self) -> Stage<'_> {
        match self {
            Download::Idle => Stage::Idle,
            Download::Running(version) => Stage::Running(version),
            Download::Ready(version, _) => Stage::Ready(version),
            Download::Failed(failure) => Stage::Failed {
                version: &failure.version,
                by_itself: failure.by_itself,
            },
        }
    }
}

/// The download's state without its bytes, for [`decide`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage<'a> {
    Idle,
    Running(&'a str),
    Ready(&'a str),
    Failed { version: &'a str, by_itself: bool },
}

/// What [`decide`] goes by.
#[derive(Debug, Clone, Copy)]
struct Facts<'a> {
    /// The newer version found, if any.
    found: Option<&'a str>,
    download: Stage<'a>,
    /// The `autoUpdate` setting.
    auto_update: bool,
    /// This copy can install a new version with nobody there: see
    /// [`auto_capable`].
    auto_capable: bool,
    /// No window on screen for a minute, no sign-in, no round of duties.
    idle: bool,
    /// A notification already went out for the version found.
    told: bool,
    /// The user saw the version found in the window.
    seen: bool,
    /// The version found is the one the run before installed by itself and
    /// whose setup didn't take: see [`Markers::unfinished`].
    unfinished: bool,
}

/// What a tick, or an event that changes the facts, does next.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    StartDownload(String),
    Install(String),
    NotifyUser(String),
    Nothing,
}

/// Everything an update does by itself is decided here, from the facts
/// alone.
fn decide(facts: Facts) -> Step {
    let Some(version) = facts.found else {
        return Step::Nothing;
    };
    // At most one notification per version.
    let tell = |hush: bool| {
        if hush {
            Step::Nothing
        } else {
            Step::NotifyUser(version.to_owned())
        }
    };
    // An attempt made by itself failed out of sight, in this run or, for a
    // setup that didn't take once the app had gone, in the run before: the
    // user hears of it, whatever the window showed of the version before.
    // Nothing is downloaded or installed by itself for it now.
    if facts.unfinished
        || matches!(
            facts.download,
            Stage::Failed { version: failed, by_itself: true } if failed == version
        )
    {
        return tell(facts.told);
    }
    if !facts.auto_update || !facts.auto_capable {
        // The user installs it: from the window, or from the release page.
        // Seen there already, it needs no notification.
        return tell(facts.told || facts.seen);
    }
    match facts.download {
        // One download at a time: a newer version waits for this one to end.
        Stage::Running(_) => Step::Nothing,
        Stage::Ready(ready) if ready == version => {
            if facts.idle {
                Step::Install(version.to_owned())
            } else {
                Step::Nothing
            }
        }
        // Seen failing in the window: tried again from there, or after the
        // next look.
        Stage::Failed {
            version: failed, ..
        } if failed == version => Step::Nothing,
        // Nothing yet, or what is kept is for an older version.
        _ => Step::StartDownload(version.to_owned()),
    }
}

/// What the automatic install checks again once it holds `ops`.
#[derive(Debug, Clone, Copy)]
struct Recheck<'a> {
    /// The version [`decide`] chose to install.
    version: &'a str,
    /// The newer version found now.
    found: Option<&'a str>,
    /// The version downloaded and kept now, if any.
    ready: Option<&'a str>,
    /// An install is under way: the user pressed Install.
    installing: bool,
    idle: bool,
    /// The `autoUpdate` setting, read again.
    auto_update: bool,
    auto_capable: bool,
    /// `version` is the one whose install by itself didn't take the run
    /// before.
    unfinished: bool,
}

/// Whether the automatic install of a version still goes ahead. Waiting for
/// `ops` can take a while, and meanwhile someone may have come back,
/// automatic installs been turned off, a newer version been found, or the
/// user pressed Install: every condition [`decide`] installed on must still
/// hold.
fn still_installs(now: Recheck) -> bool {
    now.idle
        && now.auto_update
        && now.auto_capable
        && !now.unfinished
        && !now.installing
        && now.found == Some(now.version)
        && now.ready == Some(now.version)
}

/// A look that worked. A failed attempt at the version found may be made
/// again: a download that failed starts over, an install that failed has
/// its download ready to install again. What was kept for a version other
/// than the one found goes. One under way is left to end.
fn settle(download: &mut Download, found: Option<&str>) {
    *download = match std::mem::take(download) {
        running @ Download::Running(_) => running,
        Download::Ready(version, bytes) if Some(version.as_str()) == found => {
            Download::Ready(version, bytes)
        }
        Download::Failed(Failure {
            version,
            bytes: Some(bytes),
            ..
        }) if Some(version.as_str()) == found => Download::Ready(version, bytes),
        _ => Download::Idle,
    };
}

/// Who asks [`fetch`] for an update's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    /// The update thread, on its own.
    Background,
    /// The Install button.
    User,
}

/// What [`fetch`] finds when it starts.
enum Claim {
    /// Not now: a download is under way already, or, for the background,
    /// this version failed and waits for the next look.
    Busy,
    /// This version is downloaded already.
    Kept(Arc<Vec<u8>>),
    /// The download of this version is now the one under way.
    Started,
}

fn claim(download: &mut Download, version: &str, asker: Asker) -> Claim {
    match download {
        Download::Running(_) => Claim::Busy,
        Download::Ready(ready, bytes) if ready == version => Claim::Kept(Arc::clone(bytes)),
        Download::Failed(failure) if failure.version == version && asker == Asker::Background => {
            Claim::Busy
        }
        // Only the install failed: the user tries it again with these.
        Download::Failed(Failure {
            version: failed,
            bytes: Some(bytes),
            ..
        }) if failed == version => Claim::Kept(Arc::clone(bytes)),
        _ => {
            *download = Download::Running(version.to_owned());
            Claim::Started
        }
    }
}

/// What Settings, the Accounts banner and the update dialog show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    /// Views can reach the window out of order; a lower one is older.
    pub serial: u64,
    pub current: &'static str,
    pub available: Option<Offer>,
    pub checked_at: Option<i64>,
    pub installing: bool,
    /// This copy can install a new version: installed by the setup on
    /// Windows, an app bundle on macOS (over itself, or in Applications: see
    /// `install_to`). A portable copy is replaced by hand.
    pub can_install: bool,
    /// It can do so with nobody there: on macOS, a bundle the user can't
    /// write needs an administrator's password, so the user installs it.
    pub auto_capable: bool,
    /// The folder a new version goes to when it can't replace this copy: a
    /// Mac copy run from its disk image, or from where macOS runs an app
    /// that wasn't moved to Applications. The user installs that one.
    pub install_to: Option<String>,
    pub auto_check: bool,
    /// The `autoUpdate` setting.
    pub auto_install: bool,
    /// Where the background download of the version on offer stands:
    /// `idle`, `downloading`, `ready` or `failed`.
    pub stage: &'static str,
    /// Why it failed, while `stage` is `failed`.
    pub failure: Option<UiError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Offer {
    pub version: String,
    /// The release's notes, from CHANGELOG.md.
    pub notes: Option<String>,
}

/// The stage the window shows for the version on offer; a download of
/// another version is none of its business. The version whose install by
/// itself didn't take the run before shows as failed, as only the user
/// installs it now: unless a download of it runs, or failed, in this run.
fn stage_of(
    download: &Download,
    offered: Option<&str>,
    unfinished: Option<&str>,
) -> (&'static str, Option<UiError>) {
    let Some(offered) = offered else {
        return ("idle", None);
    };
    match download {
        Download::Running(version) if version == offered => ("downloading", None),
        Download::Failed(failure) if failure.version == offered => {
            ("failed", Some(failure.error.clone()))
        }
        _ if unfinished == Some(offered) => ("failed", Some(unfinished_error(offered))),
        Download::Ready(version, _) if version == offered => ("ready", None),
        _ => ("idle", None),
    }
}

/// Why the version whose install by itself didn't take the run before is
/// left to the user.
fn unfinished_error(version: &str) -> UiError {
    UiError::new(
        "updateUnfinished",
        format!("The automatic update to {version} didn't finish."),
    )
}

fn inner(app: &AppHandle) -> MutexGuard<'_, Inner> {
    let state = app.state::<Updates>().inner();
    state.0.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn view(app: &AppHandle) -> UpdateView {
    let saved = settings::load(&app::host());
    let (can_install, auto_capable) = (can_install(), auto_capable());
    let moves_to = moves_to();
    let mut inner = inner(app);
    inner.serial += 1;
    // With a version on offer, where the updater was aimed when it found it.
    let into = if inner.found.is_some() {
        inner.found_into.clone()
    } else {
        moves_to
    };
    let available = inner.found.as_ref().map(|u| Offer {
        version: u.version.clone(),
        notes: u.body.clone().filter(|n| !n.trim().is_empty()),
    });
    let (stage, failure) = stage_of(
        &inner.download,
        available.as_ref().map(|o| o.version.as_str()),
        inner.unfinished.as_deref(),
    );
    UpdateView {
        serial: inner.serial,
        current: env!("CARGO_PKG_VERSION"),
        available,
        checked_at: inner.checked_at,
        installing: inner.installing,
        can_install,
        auto_capable,
        install_to: into.as_deref().and_then(folder_named),
        auto_check: saved.check_updates,
        auto_install: saved.auto_update,
        stage,
        failure,
    }
}

/// The newer version, for the tray menu.
pub fn available(app: &AppHandle) -> Option<String> {
    inner(app).found.as_ref().map(|u| u.version.clone())
}

/// Tell the window, and rebuild the tray menu, which may list the update;
/// off the calling thread, as a refresh reads files and the keychain.
fn changed(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let _ = app.emit("update", view(&app));
        app::refresh(&app);
    });
}

/// Whether this copy can install a new version: in its own place, or on
/// macOS in an Applications folder (see [`Place`]).
fn can_install() -> bool {
    #[cfg(windows)]
    {
        // The setup leaves its uninstaller beside the app; the portable zip
        // has none.
        std::env::current_exe().is_ok_and(|exe| {
            exe.parent()
                .is_some_and(|dir| dir.join("uninstall.exe").is_file())
        })
    }
    #[cfg(target_os = "macos")]
    {
        place().is_some()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// Where a new version goes on macOS.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// Over the bundle that runs.
    Here(PathBuf),
    /// The bundle runs where it can't be replaced: from the disk image it
    /// came on, or from the read-only copy macOS runs an app from when it
    /// wasn't moved out of its download with Finder. The new version goes to
    /// this bundle in an Applications folder instead, and starts from there.
    Applications(PathBuf),
}

/// The app's bundle, as the release names it.
#[cfg(any(target_os = "macos", test))]
const BUNDLE: &str = "Piaz Switch.app";

/// Whether `bundle` is only there for now: on a mounted disk image, or where
/// macOS runs an app from that wasn't moved out of its download with Finder.
#[cfg(any(target_os = "macos", test))]
fn in_passing(bundle: &Path, writable: impl Fn(&Path) -> bool) -> bool {
    let path = bundle.to_string_lossy();
    // A disk image can't be written; a drive of the user's own can.
    path.contains("/AppTranslocation/")
        || (path.starts_with("/Volumes/") && !bundle.parent().is_some_and(writable))
}

/// Whether `program`, kept somewhere to be run later, won't be there then:
/// it is gone already, or goes with the disk image it is on.
#[cfg(any(target_os = "macos", test))]
fn outlived(
    program: &Path,
    exists: impl Fn(&Path) -> bool,
    writable: impl Fn(&Path) -> bool,
) -> bool {
    !exists(program) || bundle_of(program).is_some_and(|bundle| in_passing(bundle, writable))
}

/// This program, when it runs from a bundle in its own place.
#[cfg(target_os = "macos")]
pub fn settled_program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    matches!(place()?, Place::Here(_)).then_some(exe)
}

/// Whether `program`, kept somewhere to be run later, is a copy of the app
/// that won't be there then. A path from another system, in settings shared
/// between computers, isn't this Mac's to judge, and neither is one that
/// can't be looked at.
#[cfg(target_os = "macos")]
pub fn is_outlived(program: &Path) -> bool {
    program.is_absolute() && outlived(program, |p| p.try_exists().unwrap_or(true), writable)
}

/// Refuse to have this copy run later when it won't be there then: the user
/// moves it to Applications first.
pub fn must_last() -> Result<(), UiError> {
    #[cfg(target_os = "macos")]
    {
        let passing = std::env::current_exe()
            .is_ok_and(|exe| bundle_of(&exe).is_some_and(|bundle| in_passing(bundle, writable)));
        if passing {
            return Err(UiError::new(
                "moveFirst",
                "This copy runs from its disk image or download, so it won't be there later. Drag Piaz Switch to Applications, open it from there, and turn this on.",
            ));
        }
    }
    Ok(())
}

/// Where a new version of the app running from `exe` goes. A copy already in
/// an Applications folder is the one updated; with none, the new version
/// goes to the computer's Applications folder when the user can write it,
/// and to their own otherwise.
#[cfg(any(target_os = "macos", test))]
fn place_for(
    exe: &Path,
    home: Option<&Path>,
    exists: impl Fn(&Path) -> bool,
    writable: impl Fn(&Path) -> bool,
) -> Option<Place> {
    let bundle = bundle_of(exe)?;
    if !in_passing(bundle, &writable) {
        return Some(Place::Here(bundle.to_path_buf()));
    }
    // The app's own name, not this copy's: Finder calls a second download
    // "Piaz Switch 2", which would go in beside the first.
    let computer = Path::new("/Applications").join(BUNDLE);
    let user = home.map(|home| home.join("Applications").join(BUNDLE));
    let into = if exists(&computer) {
        computer
    } else if let Some(user) = user.clone().filter(|user| exists(user)) {
        user
    } else if writable(Path::new("/Applications")) {
        computer
    } else {
        user?
    };
    Some(Place::Applications(into))
}

#[cfg(target_os = "macos")]
fn place() -> Option<Place> {
    let exe = std::env::current_exe().ok()?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    place_for(&exe, home.as_deref(), Path::exists, writable)
}

/// The bundle a new version goes to when it can't replace this copy.
#[cfg(target_os = "macos")]
fn moves_to() -> Option<PathBuf> {
    match place()? {
        Place::Applications(bundle) => Some(bundle),
        Place::Here(_) => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn moves_to() -> Option<PathBuf> {
    None
}

/// The folder holding `bundle`, as the window names it.
fn folder_named(bundle: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    folder_shown(bundle, home.as_deref())
}

/// The folder holding `bundle`: one in the home folder from `~`.
fn folder_shown(bundle: &Path, home: Option<&Path>) -> Option<String> {
    let folder = bundle.parent()?;
    Some(match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.to_string_lossy()),
        None => folder.to_string_lossy().into_owned(),
    })
}

/// Whether this copy can install a new version with nobody there. On macOS
/// the updater swaps the app bundle, and asks for an administrator's
/// password when the user can't write the bundle or the folder holding it;
/// such a copy is installed by the user, who is there to answer.
fn auto_capable() -> bool {
    let can = can_install();
    unattended(can, cfg!(target_os = "macos"), can && bundle_writable())
}

fn unattended(can_install: bool, macos: bool, bundle_writable: bool) -> bool {
    can_install && (!macos || bundle_writable)
}

/// Whether the user can write the running app bundle and the folder it is
/// in. Only macOS swaps a bundle. One whose new version goes to Applications
/// is installed by the user, once.
fn bundle_writable() -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(
            place(),
            Some(Place::Here(bundle)) if writable(&bundle) && bundle.parent().is_some_and(writable)
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// The `.app` bundle a program runs from.
#[cfg(any(target_os = "macos", test))]
fn bundle_of(exe: &Path) -> Option<&Path> {
    exe.ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
}

/// Whether the user running the app may write `path`, as the system judges
/// it: the owner, the group and access lists all count.
#[cfg(target_os = "macos")]
fn writable(path: &Path) -> bool {
    use std::ffi::{c_char, c_int, CString};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }
    const W_OK: c_int = 2;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a NUL-terminated string that outlives the call, and
    // access(2) only reads it.
    unsafe { access(path.as_ptr(), W_OK) == 0 }
}

/// Ask the release whether a newer version is out, and keep the answer.
/// One the user asked for counts as seen.
async fn find(app: &AppHandle, by_user: bool) -> Result<Option<String>, UiError> {
    inner(app).tried_at = Some(app::now());
    let into = moves_to();
    let mut builder = app.updater_builder().timeout(CHECK_TIMEOUT);
    if let Some(bundle) = &into {
        // The updater replaces the bundle above the program's folder.
        builder =
            builder.executable_path(bundle.join("Contents").join("MacOS").join("pitstop-app"));
    }
    let found = builder
        .build()
        .map_err(|e| UiError::new("updateCheck", e.to_string()))?
        .check()
        .await
        .map_err(|e| UiError::new("updateCheck", e.to_string()))?
        .map(|mut update| {
            update.timeout = Some(DOWNLOAD_TIMEOUT);
            update
        });
    let version = found.as_ref().map(|u| u.version.clone());
    {
        let mut inner = inner(app);
        inner.checked_at = Some(app::now());
        inner.found = found;
        inner.found_into = into;
        settle(&mut inner.download, version.as_deref());
        if by_user && version.is_some() {
            inner.seen.clone_from(&version);
        }
    }
    changed(app);
    Ok(version)
}

/// Look now and then while the app runs, if Settings allow it, and see on
/// every tick whether a download should start, an update install, or the
/// user hear of one. `unfinished` is what [`after_update`] found: that
/// version isn't installed by itself in this run.
pub fn start(app: &AppHandle, unfinished: Option<String>) {
    inner(app).unfinished = unfinished;
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_LOOK_AFTER);
        loop {
            if due(&app) {
                look(&app);
            }
            act(&app);
            std::thread::sleep(TICK);
        }
    });
}

fn due(app: &AppHandle) -> bool {
    settings::load(&app::host()).check_updates && {
        let inner = inner(app);
        look_due(inner.checked_at, inner.tried_at, app::now())
    }
}

/// The first look is due at once. Then one is due six hours after the last
/// look that worked, or a quarter of an hour after one that failed.
fn look_due(checked_at: Option<i64>, tried_at: Option<i64>, now: i64) -> bool {
    match (tried_at, checked_at) {
        (None, _) => true,
        (Some(tried), Some(checked)) if checked >= tried => now - checked >= LOOK_EVERY,
        (Some(tried), _) => now - tried >= RETRY_LOOK_AFTER,
    }
}

/// One look in the background; a failure is tried again a while later.
fn look(app: &AppHandle) {
    let _ = tauri::async_runtime::block_on(find(app, false));
}

/// See where things stand and do what [`decide`] says.
fn act(app: &AppHandle) {
    let idle = idle(app);
    let auto_update = settings::load(&app::host()).auto_update;
    let auto_capable = auto_capable();
    let step = {
        let inner = inner(app);
        let found = inner.found.as_ref().map(|u| u.version.as_str());
        let about_found = |version: &Option<String>| found.is_some() && version.as_deref() == found;
        decide(Facts {
            found,
            download: inner.download.stage(),
            auto_update,
            auto_capable,
            idle,
            told: about_found(&inner.told),
            seen: about_found(&inner.seen),
            unfinished: about_found(&inner.unfinished),
        })
    };
    match step {
        Step::StartDownload(version) => download_in_background(app, &version),
        Step::Install(version) => install_by_itself(app, &version),
        Step::NotifyUser(version) => tell(app, &version),
        Step::Nothing => {}
    }
}

/// [`act`] on a thread of its own, for a command or an event that shouldn't
/// wait on it.
fn act_soon(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || act(&app));
}

/// No window of the app on screen for a minute, no sign-in and no round of
/// duties. A window on screen starts the minute over.
fn idle(app: &AppHandle) -> bool {
    let shown = window_shown(app);
    let now = app::now();
    let hidden_since = {
        let mut inner = inner(app);
        if shown {
            inner.hidden_since = None;
        } else if inner.hidden_since.is_none() {
            inner.hidden_since = Some(now);
        }
        inner.hidden_since
    };
    hidden_long_enough(hidden_since, now)
        && !crate::signin::any_running(app)
        && !app::duties_running(app)
}

fn hidden_long_enough(hidden_since: Option<i64>, now: i64) -> bool {
    hidden_since.is_some_and(|since| now - since >= IDLE_FOR)
}

/// Whether any window of the app is on screen, minimized ones included.
fn window_shown(app: &AppHandle) -> bool {
    app.webview_windows().values().any(|window| {
        on_screen(
            window.is_visible().ok(),
            window.is_minimized().ok(),
            MINIMIZED_READS_HIDDEN,
        )
    })
}

/// macOS reports a minimized window as not visible. Windows reports it
/// visible, and a window closed while minimized stays minimized once
/// hidden, so there visibility alone tells.
const MINIMIZED_READS_HIDDEN: bool = cfg!(target_os = "macos");

/// A window counts as shown when it is visible or minimized; one that can't
/// say counts as shown too, so a failure only delays an install.
fn on_screen(visible: Option<bool>, minimized: Option<bool>, minimized_reads_hidden: bool) -> bool {
    visible != Some(false) || (minimized_reads_hidden && minimized != Some(false))
}

/// The main window came up: the minute without a window starts over, even
/// if it goes again before the next tick.
pub fn window_came_up(app: &AppHandle) {
    if let Some(updates) = app.try_state::<Updates>() {
        updates
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hidden_since = None;
    }
}

/// Download `version` on a thread of its own, then see what comes next.
fn download_in_background(app: &AppHandle, version: &str) {
    let Some(update) = inner(app).found.clone().filter(|u| u.version == version) else {
        return;
    };
    let app = app.clone();
    std::thread::spawn(move || {
        // Turned away, another download is under way and acts when it ends.
        if tauri::async_runtime::block_on(fetch(&app, &update, Asker::Background)).is_some() {
            act(&app);
        }
    });
}

/// The one way an update is downloaded, for the background and the Install
/// button alike, so a version is fetched once. None when [`claim`] turns the
/// asker away: a download is under way, which the Install button waits for.
/// A version already downloaded is handed back as it is. Progress goes out
/// as `update-progress` events.
async fn fetch(
    app: &AppHandle,
    update: &Update,
    asker: Asker,
) -> Option<Result<Arc<Vec<u8>>, UiError>> {
    let version = update.version.clone();
    let claimed = claim(&mut inner(app).download, &version, asker);
    match claimed {
        Claim::Busy => return None,
        Claim::Kept(bytes) => return Some(Ok(bytes)),
        Claim::Started => changed(app),
    }
    let progress = app.clone();
    let mut done: u64 = 0;
    let mut shown = None;
    let fetched = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                // One event per percent, or per MiB when the size is unknown.
                let step = match total.filter(|t| *t > 0) {
                    Some(total) => done * 100 / total,
                    None => done >> 20,
                };
                if shown != Some(step) {
                    shown = Some(step);
                    let _ = progress.emit(
                        "update-progress",
                        serde_json::json!({ "done": done, "total": total }),
                    );
                }
            },
            || {},
        )
        .await
        .map(Arc::new)
        .map_err(|e| UiError::new("updateDownload", e.to_string()));
    {
        let mut inner = inner(app);
        let installing = inner.installing;
        inner.download = ended(version, &fetched, installing);
    }
    changed(app);
    Some(fetched)
}

/// Where a download of `version` leaves things: ready to install, or
/// failed. While the user is installing, the Install button waits on the
/// download and its dialog shows a failure; otherwise nobody waited on it,
/// and the failure is the app's own, which the user hears of.
fn ended(version: String, fetched: &Result<Arc<Vec<u8>>, UiError>, installing: bool) -> Download {
    match fetched {
        Ok(bytes) => Download::Ready(version, Arc::clone(bytes)),
        Err(error) => Download::Failed(Failure {
            version,
            error: error.clone(),
            bytes: None,
            by_itself: !installing,
        }),
    }
}

/// The bytes of `update` for the Install button: those kept, the end of the
/// download under way, or a download of its own. Run on a blocking thread.
fn bytes_for(app: &AppHandle, update: &Update) -> Result<Arc<Vec<u8>>, UiError> {
    loop {
        if let Some(fetched) = tauri::async_runtime::block_on(fetch(app, update, Asker::User)) {
            return fetched;
        }
        // Another download is under way; its progress reaches the dialog.
        while matches!(inner(app).download, Download::Running(_)) {
            std::thread::sleep(WAIT_STEP);
        }
        if let Download::Failed(failure) = &inner(app).download {
            if failure.version == update.version {
                return Err(failure.error.clone());
            }
        }
    }
}

/// Install the kept download while nobody is looking. The new version starts
/// in the tray and says it was updated. A sign-in is never cancelled here:
/// the install waits for it to end.
fn install_by_itself(app: &AppHandle, version: &str) {
    let state = app.state::<AppState>();
    let (installed, bytes, into) = {
        // A switch under way ends first, and none starts until the app goes.
        let _op = state.ops.lock();
        // That can take a while: everything the install was decided on is
        // checked again. When something changed, the download stays as it
        // is for a later tick.
        let idle = idle(app);
        let auto_update = settings::load(&app::host()).auto_update;
        let auto_capable = auto_capable();
        let (update, bytes, into) = {
            let mut inner = inner(app);
            let go = still_installs(Recheck {
                version,
                found: inner.found.as_ref().map(|u| u.version.as_str()),
                ready: match inner.download.stage() {
                    Stage::Ready(ready) => Some(ready),
                    _ => None,
                },
                installing: inner.installing,
                idle,
                auto_update,
                auto_capable,
                unfinished: inner.unfinished.as_deref() == Some(version),
            });
            if !go {
                return;
            }
            // Both there, as checked just now.
            let (Some(update), Download::Ready(_, bytes)) = (&inner.found, &inner.download) else {
                return;
            };
            let (update, bytes) = (update.clone(), Arc::clone(bytes));
            inner.installing = true;
            (update, bytes, inner.found_into.clone())
        };
        changed(app);
        let installed = put_in_place(&update, &bytes, Marker::Hide, into.as_deref());
        (installed, bytes, into)
    };
    let error = match installed {
        Ok(()) => start_again(app, into.as_deref()),
        Err(error) => error,
    };
    {
        // Not tried again by itself before the next look; the user is told,
        // and installing it from the dialog needs no new download.
        let mut inner = inner(app);
        inner.installing = false;
        inner.download = Download::Failed(Failure {
            version: version.to_owned(),
            error,
            bytes: Some(bytes),
            by_itself: true,
        });
    }
    changed(app);
    act(app);
}

/// How the new version starts, told by a file it reads at start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    /// With its window, as the user asked for the update.
    Show,
    /// In the tray, as the update installed by itself.
    Hide,
}

/// Put `bytes` in place: over the copy that runs, or in the bundle `into`
/// the updater was aimed at. The caller holds `ops`, so no switch is left
/// half done. The marker goes first, for the new version to read, and goes
/// again if the install fails. On Windows the setup takes over and this
/// process ends here; elsewhere this returns, and the caller starts the app
/// again.
fn put_in_place(
    update: &Update,
    bytes: &[u8],
    marker: Marker,
    into: Option<&Path>,
) -> Result<(), UiError> {
    let failed = |error: String| UiError::new("updateInstall", error);
    // No copy there yet: an empty bundle for the updater to swap the new
    // one with.
    let made = match into {
        Some(bundle) if !bundle.exists() => {
            std::fs::create_dir_all(bundle).map_err(|e| failed(e.to_string()))?;
            Some(bundle)
        }
        _ => None,
    };
    let host = app::host();
    let (path, content) = match marker {
        Marker::Show => (marker_path(&host, SHOW_AFTER_UPDATE), String::new()),
        Marker::Hide => (
            marker_path(&host, HIDE_AFTER_UPDATE),
            update.version.clone(),
        ),
    };
    let _ = host.write_atomic(&path, content.as_bytes());
    let installed = update.install(bytes);
    if installed.is_err() {
        let _ = host.remove_file(&path);
        // Only while it is still empty. Should the updater have moved it away
        // and failed to put it back, it keeps it as a "(previous version)",
        // which is empty too.
        if let Some(bundle) = made {
            let _ = std::fs::remove_dir(bundle);
        }
    }
    installed.map_err(|e| failed(e.to_string()))
}

/// Start the new version and end this one. A new version put in another
/// bundle starts from there once this process has gone, so it isn't taken
/// for a second copy and turned away.
fn start_again(app: &AppHandle, into: Option<&Path>) -> ! {
    let Some(bundle) = into else { app.restart() };
    let mut waiting = Command::new("/bin/sh");
    waiting
        .arg("-c")
        .arg(r#"while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open -n "$1""#)
        .arg(std::process::id().to_string())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A group of its own, so nothing aimed at this app's group ends it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut waiting, 0);
    if waiting.spawn().is_err() {
        // This copy at least comes back.
        app.restart()
    }
    app.exit(0);
    // The app ends from its event loop.
    loop {
        std::thread::park();
    }
}

/// Say once per version that one is out; a click opens the update dialog.
fn tell(app: &AppHandle, version: &str) {
    {
        let mut inner = inner(app);
        if inner.told.as_deref() == Some(version) {
            return;
        }
        inner.told = Some(version.to_owned());
    }
    let lang = Lang::resolve(settings::load(&app::host()).language.as_deref());
    toast::post(
        app,
        &lang.update_out(version),
        lang.update_out_why(),
        None,
        Act::Update,
    );
}

/// The version on offer is in front of the user: no notification says it
/// is out.
fn saw(app: &AppHandle, version: &str) {
    let mut inner = inner(app);
    if inner.found.as_ref().is_some_and(|u| u.version == version) {
        inner.seen = Some(version.to_owned());
    }
}

#[tauri::command]
pub async fn update_status(app: AppHandle) -> UpdateView {
    tauri::async_runtime::spawn_blocking(move || view(&app))
        .await
        .expect("reading the update state panicked")
}

/// Look now, from Settings' Check for Updates.
#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<UpdateView, UiError> {
    find(&app, true).await?;
    act_soon(&app);
    Ok(view(&app))
}

/// The window opened the update dialog for `version`.
#[tauri::command]
pub async fn update_seen(app: AppHandle, version: String) {
    saw(&app, &version);
}

#[tauri::command]
pub async fn set_check_updates(app: AppHandle, on: bool) -> Result<(), UiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = app::host();
        let mut saved = settings::load(&host);
        saved.check_updates = on;
        settings::save(&host, &saved).map_err(|e| UiError::from(&e))?;
        changed(&app);
        std::thread::spawn(move || {
            if on && due(&app) {
                look(&app);
            }
            act(&app);
        });
        Ok(())
    })
    .await
    .expect("saving the update setting panicked")
}

/// Install updates by themselves, or leave them to the user.
#[tauri::command]
pub async fn set_auto_update(app: AppHandle, on: bool) -> Result<(), UiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = app::host();
        let mut saved = settings::load(&host);
        saved.auto_update = on;
        settings::save(&host, &saved).map_err(|e| UiError::from(&e))?;
        if let Some(version) = available(&app) {
            saw(&app, &version);
        }
        changed(&app);
        act_soon(&app);
        Ok(())
    })
    .await
    .expect("saving the update setting panicked")
}

/// Install the update and start again, from the update dialog: with the
/// bytes downloaded in the background, at the end of that download, or
/// after a download of its own. Progress goes out as `update-progress`
/// events. On Windows the setup takes over and starts the new version
/// itself; this call returns only when something failed.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), UiError> {
    if !can_install() {
        // The setup would install a second copy beside a portable one.
        return Err(UiError::new(
            "updateManual",
            "This copy isn't installed; download the new version instead.",
        ));
    }
    // Counted before the install restarts the app; it is sent from the queue.
    tauri::async_runtime::spawn_blocking(|| crate::telemetry::feature("update.install"))
        .await
        .ok();
    let (update, into) = {
        let mut inner = inner(&app);
        if inner.installing {
            return Err(UiError::new(
                "updateBusy",
                "An update is already being installed.",
            ));
        }
        let update = inner
            .found
            .clone()
            .ok_or_else(|| UiError::new("noUpdate", "There is no update to install."))?;
        inner.installing = true;
        // In front of the user: no notification says it is out.
        inner.seen = Some(update.version.clone());
        (update, inner.found_into.clone())
    };
    changed(&app);
    let handle = app.clone();
    let error = tauri::async_runtime::spawn_blocking(move || {
        let bytes = match bytes_for(&handle, &update) {
            Ok(bytes) => bytes,
            Err(error) => return error,
        };
        // Asked for by the user: no sign-in is left running when the app
        // goes.
        crate::signin::cancel(&handle);
        let installed = {
            let state = handle.state::<AppState>();
            let _op = state.ops.lock();
            put_in_place(&update, &bytes, Marker::Show, into.as_deref())
        };
        match installed {
            Ok(()) => start_again(&handle, into.as_deref()),
            Err(error) => error,
        }
    })
    .await
    .unwrap_or_else(|e| UiError::new("updateInstall", e.to_string()));
    inner(&app).installing = false;
    changed(&app);
    Err(error)
}

fn marker_path(host: &dyn Host, name: &str) -> PathBuf {
    host.home().join(".pitstop").join(name)
}

/// What the version before asked of this start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterUpdate {
    /// The user asked for the update: show the window, even if started
    /// hidden.
    Show,
    /// It installed by itself: stay in the tray and say so.
    Hidden,
    /// Not right after an update.
    None,
}

/// What the markers left by the version before tell this start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Markers {
    pub after: AfterUpdate,
    /// The version an install by itself was started for, when that isn't
    /// the version running: on Windows the app goes as soon as the setup
    /// starts, and that setup then failed or was cancelled. Installing it by
    /// itself again would end this run the same way, so in this run the user
    /// is told and installs it.
    pub unfinished: Option<String>,
}

/// Read, and remove, what the version before left for this start. Answers
/// once; when both are there, showing the window wins.
pub fn after_update() -> Markers {
    after_update_on(&app::host(), env!("CARGO_PKG_VERSION"))
}

fn after_update_on(host: &dyn Host, running: &str) -> Markers {
    let take = |name| {
        let path = marker_path(host, name);
        let content = host.read(&path).ok().flatten();
        if content.is_some() {
            let _ = host.remove_file(&path);
        }
        content
    };
    let show = take(SHOW_AFTER_UPDATE).is_some();
    let hidden_for = take(HIDE_AFTER_UPDATE)
        .map(|version| String::from_utf8_lossy(&version).trim().to_owned())
        .filter(|version| !version.is_empty());
    // Left for the version that is running: the setup finished.
    let finished = hidden_for.as_deref() == Some(running);
    let after = if show {
        AfterUpdate::Show
    } else if finished {
        AfterUpdate::Hidden
    } else {
        AfterUpdate::None
    };
    Markers {
        after,
        unfinished: hidden_for.filter(|_| !finished),
    }
}

/// The release page, for a copy that can't replace itself.
#[tauri::command]
pub fn open_releases(app: AppHandle) -> Result<(), UiError> {
    app.opener()
        .open_url(RELEASES, None::<&str>)
        .map_err(|e| UiError::new("open", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: &str = "0.8.0";
    const NEWER: &str = "0.8.1";

    /// A newer version found, nothing downloaded yet, everything allowed,
    /// a window on screen, nothing said or seen.
    fn facts() -> Facts<'static> {
        Facts {
            found: Some(V),
            download: Stage::Idle,
            auto_update: true,
            auto_capable: true,
            idle: false,
            told: false,
            seen: false,
            unfinished: false,
        }
    }

    fn start(version: &str) -> Step {
        Step::StartDownload(version.into())
    }

    fn failed_stage(version: &str, by_itself: bool) -> Stage<'_> {
        Stage::Failed { version, by_itself }
    }

    #[test]
    fn a_version_found_starts_its_download() {
        assert_eq!(decide(facts()), start(V));
        assert_eq!(
            decide(Facts {
                idle: true,
                seen: true,
                ..facts()
            }),
            start(V),
            "idle or not, seen or not"
        );
    }

    #[test]
    fn nothing_starts_over_a_download_under_way() {
        for running in [V, NEWER, "0.7.9"] {
            for idle in [false, true] {
                assert_eq!(
                    decide(Facts {
                        download: Stage::Running(running),
                        idle,
                        ..facts()
                    }),
                    Step::Nothing,
                    "{running}"
                );
            }
        }
    }

    #[test]
    fn a_ready_download_installs_only_when_idle() {
        let ready = Facts {
            download: Stage::Ready(V),
            ..facts()
        };
        assert_eq!(
            decide(Facts {
                idle: true,
                ..ready
            }),
            Step::Install(V.into())
        );
        assert_eq!(decide(ready), Step::Nothing, "a window on screen");
    }

    #[test]
    fn with_automatic_updates_off_the_user_is_told_once_unless_they_saw_it() {
        for download in [Stage::Idle, Stage::Running(V), Stage::Ready(V)] {
            let off = Facts {
                download,
                auto_update: false,
                idle: true,
                ..facts()
            };
            assert_eq!(decide(off), Step::NotifyUser(V.into()), "{download:?}");
            assert_eq!(
                decide(Facts { told: true, ..off }),
                Step::Nothing,
                "{download:?}: once"
            );
            assert_eq!(
                decide(Facts { seen: true, ..off }),
                Step::Nothing,
                "{download:?}: seen in the window"
            );
        }
    }

    #[test]
    fn a_copy_that_cant_install_by_itself_never_downloads_and_tells_once() {
        let manual = Facts {
            auto_capable: false,
            idle: true,
            ..facts()
        };
        assert_eq!(decide(manual), Step::NotifyUser(V.into()));
        assert_eq!(
            decide(Facts {
                told: true,
                ..manual
            }),
            Step::Nothing
        );
        assert_eq!(
            decide(Facts {
                seen: true,
                ..manual
            }),
            Step::Nothing
        );
        assert_eq!(
            decide(Facts {
                download: Stage::Ready(V),
                ..manual
            }),
            Step::NotifyUser(V.into()),
            "never installs by itself"
        );
    }

    #[test]
    fn a_failure_out_of_sight_tells_once_even_if_seen_and_isnt_tried_again() {
        for (auto_update, auto_capable) in [(true, true), (false, true), (true, false)] {
            let failed = Facts {
                download: failed_stage(V, true),
                auto_update,
                auto_capable,
                idle: true,
                ..facts()
            };
            assert_eq!(decide(failed), Step::NotifyUser(V.into()));
            assert_eq!(
                decide(Facts {
                    seen: true,
                    ..failed
                }),
                Step::NotifyUser(V.into()),
                "seen before it failed"
            );
            assert_eq!(
                decide(Facts {
                    told: true,
                    seen: true,
                    ..failed
                }),
                Step::Nothing,
                "no download, no second notification"
            );
        }
    }

    #[test]
    fn a_failure_the_user_saw_is_left_to_them() {
        let failed = Facts {
            download: failed_stage(V, false),
            idle: true,
            seen: true,
            ..facts()
        };
        assert_eq!(
            decide(failed),
            Step::Nothing,
            "no download, no notification"
        );
    }

    #[test]
    fn a_newer_version_replaces_what_was_kept() {
        for download in [
            Stage::Ready(V),
            failed_stage(V, true),
            failed_stage(V, false),
        ] {
            assert_eq!(
                decide(Facts {
                    found: Some(NEWER),
                    download,
                    idle: true,
                    ..facts()
                }),
                start(NEWER),
                "{download:?}"
            );
        }
    }

    #[test]
    fn nothing_found_does_nothing() {
        for download in [Stage::Idle, Stage::Ready(V), failed_stage(V, true)] {
            for (auto_update, auto_capable) in [(true, true), (false, true), (true, false)] {
                assert_eq!(
                    decide(Facts {
                        found: None,
                        download,
                        auto_update,
                        auto_capable,
                        idle: true,
                        told: false,
                        seen: false,
                        unfinished: false,
                    }),
                    Step::Nothing
                );
            }
        }
    }

    #[test]
    fn a_version_whose_install_didnt_take_the_run_before_is_left_to_the_user() {
        let stages = [
            Stage::Idle,
            Stage::Running(V),
            Stage::Ready(V),
            failed_stage(V, true),
            failed_stage(V, false),
        ];
        for download in stages {
            for (auto_update, auto_capable) in [(true, true), (false, true), (true, false)] {
                for idle in [false, true] {
                    for seen in [false, true] {
                        let unfinished = Facts {
                            download,
                            auto_update,
                            auto_capable,
                            idle,
                            seen,
                            unfinished: true,
                            ..facts()
                        };
                        assert_eq!(
                            decide(unfinished),
                            Step::NotifyUser(V.into()),
                            "{download:?}: told, even if seen"
                        );
                        assert_eq!(
                            decide(Facts {
                                told: true,
                                ..unfinished
                            }),
                            Step::Nothing,
                            "{download:?}: never installed or downloaded by itself in this run"
                        );
                    }
                }
            }
        }
        // A newer version found since goes the usual way.
        assert_eq!(
            decide(Facts {
                found: Some(NEWER),
                download: Stage::Idle,
                idle: true,
                ..facts()
            }),
            start(NEWER)
        );
    }

    /// Everything still as the tick saw it when it chose to install V.
    fn recheck() -> Recheck<'static> {
        Recheck {
            version: V,
            found: Some(V),
            ready: Some(V),
            installing: false,
            idle: true,
            auto_update: true,
            auto_capable: true,
            unfinished: false,
        }
    }

    #[test]
    fn the_install_goes_ahead_only_if_nothing_changed_while_it_waited() {
        assert!(still_installs(recheck()));
        let changed = [
            (
                Recheck {
                    idle: false,
                    ..recheck()
                },
                "someone came back, or a sign-in or duties round started",
            ),
            (
                Recheck {
                    auto_update: false,
                    ..recheck()
                },
                "automatic installs turned off",
            ),
            (
                Recheck {
                    auto_capable: false,
                    ..recheck()
                },
                "it would ask for a password now",
            ),
            (
                Recheck {
                    installing: true,
                    ..recheck()
                },
                "the user pressed Install",
            ),
            (
                Recheck {
                    unfinished: true,
                    ..recheck()
                },
                "its install didn't take the run before",
            ),
            (
                Recheck {
                    found: Some(NEWER),
                    ..recheck()
                },
                "a newer version was found",
            ),
            (
                Recheck {
                    found: None,
                    ..recheck()
                },
                "withdrawn",
            ),
            (
                Recheck {
                    ready: None,
                    ..recheck()
                },
                "no longer downloaded",
            ),
            (
                Recheck {
                    ready: Some(NEWER),
                    ..recheck()
                },
                "another version downloaded",
            ),
        ];
        for (now, why) in changed {
            assert!(!still_installs(now), "{why}");
        }
    }

    #[test]
    fn only_a_copy_that_needs_no_password_installs_by_itself() {
        assert!(
            unattended(true, false, false),
            "Windows: no bundle to write"
        );
        assert!(unattended(true, false, true));
        assert!(
            unattended(true, true, true),
            "macOS, a bundle the user owns"
        );
        assert!(
            !unattended(true, true, false),
            "macOS, in an admin's folder"
        );
        for (macos, writable) in [(false, false), (false, true), (true, true)] {
            assert!(!unattended(false, macos, writable), "a portable copy");
        }
    }

    #[test]
    fn the_bundle_is_the_app_folder_the_program_runs_from() {
        let exe = Path::new("/Applications/Piaz Switch.app/Contents/MacOS/pitstop-app");
        assert_eq!(
            bundle_of(exe),
            Some(Path::new("/Applications/Piaz Switch.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/pitstop-app")), None);
    }

    /// Where a new version goes, with `there` the paths that exist and
    /// `open` those the user can write.
    fn place_with(exe: &str, there: &[&str], open: &[&str]) -> Option<Place> {
        let has = |list: &[&str], path: &Path| list.iter().any(|p| Path::new(p) == path);
        place_for(
            Path::new(exe),
            Some(Path::new("/Users/ben")),
            |p| has(there, p),
            |p| has(open, p),
        )
    }

    fn into(path: &str) -> Option<Place> {
        Some(Place::Applications(PathBuf::from(path)))
    }

    const TRANSLOCATED: &str =
        "/private/var/folders/x1/abc/T/AppTranslocation/1F2E/d/Piaz Switch.app/Contents/MacOS/pitstop-app";
    const ON_IMAGE: &str = "/Volumes/Piaz Switch/Piaz Switch.app/Contents/MacOS/pitstop-app";

    #[test]
    fn a_copy_in_its_own_place_is_replaced_where_it_is() {
        assert_eq!(
            place_with(
                "/Applications/Piaz Switch.app/Contents/MacOS/pitstop-app",
                &[],
                &[]
            ),
            Some(Place::Here(PathBuf::from("/Applications/Piaz Switch.app")))
        );
        // A drive of the user's own, not a disk image.
        assert_eq!(
            place_with(
                "/Volumes/Work/Apps/Piaz Switch.app/Contents/MacOS/pitstop-app",
                &[],
                &["/Volumes/Work/Apps"]
            ),
            Some(Place::Here(PathBuf::from(
                "/Volumes/Work/Apps/Piaz Switch.app"
            )))
        );
        assert_eq!(place_with("/usr/local/bin/pitstop-app", &[], &[]), None);
    }

    #[test]
    fn a_copy_run_from_its_disk_image_or_never_moved_goes_to_applications() {
        for exe in [ON_IMAGE, TRANSLOCATED] {
            assert_eq!(
                place_with(exe, &[], &["/Applications"]),
                into("/Applications/Piaz Switch.app"),
                "{exe}: the computer's Applications folder"
            );
            assert_eq!(
                place_with(exe, &[], &[]),
                into("/Users/ben/Applications/Piaz Switch.app"),
                "{exe}: the user's own, when they can't write the computer's"
            );
        }
    }

    #[test]
    fn a_copy_already_in_applications_is_the_one_updated() {
        assert_eq!(
            place_with(
                TRANSLOCATED,
                &["/Applications/Piaz Switch.app"],
                &["/Applications"]
            ),
            into("/Applications/Piaz Switch.app")
        );
        // Even one only an administrator can change: macOS asks for the
        // password.
        assert_eq!(
            place_with(ON_IMAGE, &["/Applications/Piaz Switch.app"], &[]),
            into("/Applications/Piaz Switch.app")
        );
        assert_eq!(
            place_with(
                ON_IMAGE,
                &["/Users/ben/Applications/Piaz Switch.app"],
                &["/Applications"]
            ),
            into("/Users/ben/Applications/Piaz Switch.app")
        );
    }

    #[test]
    fn the_computers_copy_comes_first_and_with_no_place_the_user_downloads() {
        assert_eq!(
            place_with(
                TRANSLOCATED,
                &[
                    "/Applications/Piaz Switch.app",
                    "/Users/ben/Applications/Piaz Switch.app"
                ],
                &[]
            ),
            into("/Applications/Piaz Switch.app")
        );
        // No home folder, and the computer's Applications folder is locked.
        assert_eq!(
            place_for(Path::new(ON_IMAGE), None, |_| false, |_| false),
            None
        );
    }

    #[test]
    fn a_renamed_copy_updates_the_app_under_its_own_name() {
        assert_eq!(
            place_with(
                "/private/var/folders/x1/T/AppTranslocation/1F2E/d/Piaz Switch 2.app/Contents/MacOS/pitstop-app",
                &["/Applications/Piaz Switch.app"],
                &["/Applications"]
            ),
            into("/Applications/Piaz Switch.app")
        );
        // In a place of its own the user's name for it stays.
        assert_eq!(
            place_with(
                "/Applications/Switch.app/Contents/MacOS/pitstop-app",
                &[],
                &[]
            ),
            Some(Place::Here(PathBuf::from("/Applications/Switch.app")))
        );
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(
            BUNDLE,
            format!("{}.app", config["productName"].as_str().unwrap())
        );
    }

    #[test]
    fn a_program_gone_or_on_a_disk_image_is_outlived() {
        let check = |program: &str, there: bool, open: &str| {
            outlived(Path::new(program), |_| there, |p| p == Path::new(open))
        };
        let settled = "/Applications/Piaz Switch.app/Contents/MacOS/pitstop-app";
        assert!(!check(settled, true, "/Applications"));
        assert!(!check(settled, true, ""), "in an administrator's folder");
        assert!(check(settled, false, "/Applications"), "gone");
        assert!(check(ON_IMAGE, false, ""), "the image is ejected");
        assert!(check(ON_IMAGE, true, ""), "the image is still mounted");
        assert!(check(TRANSLOCATED, true, ""));
        let drive = "/Volumes/Work/Apps/Piaz Switch.app/Contents/MacOS/pitstop-app";
        assert!(
            !check(drive, true, "/Volumes/Work/Apps"),
            "the user's drive"
        );
        assert!(!check("/usr/local/bin/piaz-switch", true, ""), "no bundle");
    }

    #[test]
    fn the_folder_shown_is_named_from_home_when_it_is_there() {
        let home = Some(Path::new("/Users/ben"));
        assert_eq!(
            folder_shown(Path::new("/Applications/Piaz Switch.app"), home).as_deref(),
            Some("/Applications")
        );
        assert_eq!(
            folder_shown(Path::new("/Users/ben/Applications/Piaz Switch.app"), home).as_deref(),
            Some("~/Applications")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_folder_the_user_cant_write_is_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        assert!(writable(dir.path()));
        let locked = dir.path().join("Locked.app");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!writable(&locked));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!writable(&dir.path().join("missing")));
    }

    fn ready(version: &str) -> Download {
        Download::Ready(version.into(), Arc::new(vec![1, 2, 3]))
    }

    fn failed(version: &str, bytes: bool, by_itself: bool) -> Download {
        Download::Failed(Failure {
            version: version.into(),
            error: UiError::new("updateDownload", "timed out"),
            bytes: bytes.then(|| Arc::new(vec![1, 2, 3])),
            by_itself,
        })
    }

    #[test]
    fn a_look_clears_failures_and_what_another_version_kept() {
        let mut download = failed(V, false, true);
        settle(&mut download, Some(V));
        assert_eq!(
            download.stage(),
            Stage::Idle,
            "downloaded again once per look"
        );

        let mut download = failed(V, true, true);
        settle(&mut download, Some(V));
        assert_eq!(
            download.stage(),
            Stage::Ready(V),
            "installed again from the download kept"
        );

        let mut download = failed(V, true, true);
        settle(&mut download, Some(NEWER));
        assert_eq!(download.stage(), Stage::Idle);

        let mut download = ready(V);
        settle(&mut download, Some(NEWER));
        assert_eq!(download.stage(), Stage::Idle);

        let mut download = ready(V);
        settle(&mut download, None);
        assert_eq!(download.stage(), Stage::Idle, "withdrawn");

        let mut download = ready(V);
        settle(&mut download, Some(V));
        assert_eq!(download.stage(), Stage::Ready(V), "kept for the same one");

        let mut download = Download::Running(V.into());
        settle(&mut download, Some(NEWER));
        assert_eq!(download.stage(), Stage::Running(V), "left to end");
    }

    #[test]
    fn one_download_at_a_time_and_never_twice() {
        for asker in [Asker::Background, Asker::User] {
            let mut download = Download::Idle;
            assert!(matches!(claim(&mut download, V, asker), Claim::Started));
            assert_eq!(download.stage(), Stage::Running(V));
            assert!(matches!(claim(&mut download, V, asker), Claim::Busy));
            assert!(matches!(claim(&mut download, NEWER, asker), Claim::Busy));

            let mut download = ready(V);
            let Claim::Kept(bytes) = claim(&mut download, V, asker) else {
                panic!("downloaded again");
            };
            assert_eq!(*bytes, vec![1, 2, 3]);
            assert_eq!(download.stage(), Stage::Ready(V));

            let mut download = ready(V);
            assert!(matches!(claim(&mut download, NEWER, asker), Claim::Started));
            assert_eq!(download.stage(), Stage::Running(NEWER));

            let mut download = failed(V, true, true);
            assert!(matches!(claim(&mut download, NEWER, asker), Claim::Started));
        }
    }

    #[test]
    fn a_download_ends_ready_or_failed_for_whoever_waited_on_it() {
        let bytes = Arc::new(vec![1, 2, 3]);
        for installing in [false, true] {
            let download = ended(V.into(), &Ok(Arc::clone(&bytes)), installing);
            let Download::Ready(version, kept) = download else {
                panic!("not ready");
            };
            assert_eq!((version.as_str(), &*kept), (V, &vec![1, 2, 3]));
        }

        let error = UiError::new("updateDownload", "timed out");
        let Download::Failed(nobody) = ended(V.into(), &Err(error.clone()), false) else {
            panic!("not failed");
        };
        assert!(nobody.by_itself, "nobody waited: the user is told");
        assert!(nobody.bytes.is_none());
        assert_eq!(
            (nobody.version.as_str(), nobody.error.code),
            (V, "updateDownload")
        );

        let Download::Failed(waited) = ended(V.into(), &Err(error), true) else {
            panic!("not failed");
        };
        assert!(
            !waited.by_itself,
            "the Install press waited: its dialog shows it"
        );
        assert!(waited.bytes.is_none());
    }

    #[test]
    fn a_failed_version_waits_for_the_next_look_unless_the_user_tries_again() {
        for bytes in [false, true] {
            let mut download = failed(V, bytes, true);
            assert!(matches!(
                claim(&mut download, V, Asker::Background),
                Claim::Busy
            ));
            assert_eq!(download.stage(), failed_stage(V, true), "left as it was");
        }

        let mut download = failed(V, false, true);
        assert!(matches!(
            claim(&mut download, V, Asker::User),
            Claim::Started
        ));
        assert_eq!(download.stage(), Stage::Running(V));

        let mut download = failed(V, true, true);
        let Claim::Kept(bytes) = claim(&mut download, V, Asker::User) else {
            panic!("an install that failed downloads again");
        };
        assert_eq!(*bytes, vec![1, 2, 3]);
    }

    #[test]
    fn the_window_sees_the_stage_of_the_version_on_offer() {
        assert_eq!(stage_of(&Download::Idle, Some(V), None), ("idle", None));
        assert_eq!(
            stage_of(&Download::Running(V.into()), Some(V), None),
            ("downloading", None)
        );
        assert_eq!(stage_of(&ready(V), Some(V), None), ("ready", None));
        let (stage, failure) = stage_of(&failed(V, false, true), Some(V), None);
        assert_eq!(stage, "failed");
        assert_eq!(failure.map(|f| f.code), Some("updateDownload"));
        assert_eq!(stage_of(&ready(V), Some(NEWER), None), ("idle", None));
        assert_eq!(
            stage_of(&Download::Running(V.into()), None, None),
            ("idle", None)
        );
    }

    #[test]
    fn a_version_whose_install_didnt_take_the_run_before_shows_as_failed() {
        let code = |download: &Download, offered| {
            let (stage, failure) = stage_of(download, offered, Some(V));
            (stage, failure.map(|f| f.code))
        };
        for download in [Download::Idle, ready(V), ready("0.7.9")] {
            assert_eq!(
                code(&download, Some(V)),
                ("failed", Some("updateUnfinished")),
                "only the user installs it"
            );
        }
        assert_eq!(
            code(&Download::Running(V.into()), Some(V)),
            ("downloading", None),
            "the user's download of it"
        );
        assert_eq!(
            code(&failed(V, false, false), Some(V)),
            ("failed", Some("updateDownload")),
            "the user's attempt failed"
        );
        assert_eq!(
            code(&ready(NEWER), Some(NEWER)),
            ("ready", None),
            "a newer version goes the usual way"
        );
        assert_eq!(code(&Download::Idle, None), ("idle", None), "none on offer");
    }

    #[test]
    fn looks_come_every_six_hours_and_soon_after_a_failure() {
        let at = 1_000_000;
        assert!(look_due(None, None, at), "the first one");

        // The last look worked.
        assert!(!look_due(Some(at), Some(at), at + 60));
        assert!(!look_due(Some(at), Some(at), at + LOOK_EVERY - 1));
        assert!(look_due(Some(at), Some(at), at + LOOK_EVERY));
        assert!(
            !look_due(Some(at + 5), Some(at), at + 20 * 60),
            "it took a while"
        );

        // The last look failed, whether one worked before or not.
        for checked in [None, Some(at - LOOK_EVERY)] {
            assert!(!look_due(checked, Some(at), at + 30), "not on every tick");
            assert!(!look_due(checked, Some(at), at + RETRY_LOOK_AFTER - 1));
            assert!(look_due(checked, Some(at), at + RETRY_LOOK_AFTER));
        }
    }

    #[test]
    fn idle_takes_a_minute_without_a_window() {
        assert!(!hidden_long_enough(None, 1_000));
        assert!(!hidden_long_enough(Some(1_000), 1_059));
        assert!(hidden_long_enough(Some(1_000), 1_060));
    }

    #[test]
    fn a_minimized_window_counts_as_shown() {
        for macos in [false, true] {
            assert!(on_screen(Some(true), Some(false), macos), "on screen");
            assert!(
                on_screen(Some(true), Some(true), macos),
                "Windows: minimized"
            );
            assert!(!on_screen(Some(false), Some(false), macos), "closed");
            assert!(on_screen(None, Some(false), macos), "can't say");
        }
        assert!(on_screen(Some(false), Some(true), true), "macOS: minimized");
        assert!(on_screen(Some(false), None, true), "macOS: can't say");
        assert!(
            !on_screen(Some(false), Some(true), false),
            "Windows: closed while minimized"
        );
    }

    fn home() -> (tempfile::TempDir, pitstop_core::RealHost) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".pitstop")).unwrap();
        let host = pitstop_core::RealHost::with_home(dir.path().to_path_buf());
        (dir, host)
    }

    fn put(host: &dyn Host, name: &str, content: &str) {
        std::fs::write(marker_path(host, name), content).unwrap();
    }

    fn there(host: &dyn Host, name: &str) -> bool {
        marker_path(host, name).exists()
    }

    fn markers(after: AfterUpdate, unfinished: Option<&str>) -> Markers {
        Markers {
            after,
            unfinished: unfinished.map(str::to_owned),
        }
    }

    #[test]
    fn the_start_after_an_update_follows_the_markers_once() {
        let (_dir, host) = home();
        let none = markers(AfterUpdate::None, None);
        assert_eq!(after_update_on(&host, V), none);

        put(&host, SHOW_AFTER_UPDATE, "");
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::Show, None),
            "as 0.7.0 writes it"
        );
        assert!(!there(&host, SHOW_AFTER_UPDATE));
        assert_eq!(after_update_on(&host, V), none, "answers once");

        put(&host, HIDE_AFTER_UPDATE, V);
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::Hidden, None)
        );
        assert!(!there(&host, HIDE_AFTER_UPDATE));
        assert_eq!(after_update_on(&host, V), none);

        put(&host, SHOW_AFTER_UPDATE, "");
        put(&host, HIDE_AFTER_UPDATE, V);
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::Show, None),
            "showing wins"
        );
        assert!(!there(&host, SHOW_AFTER_UPDATE));
        assert!(!there(&host, HIDE_AFTER_UPDATE));
        assert_eq!(after_update_on(&host, V), none);
    }

    #[test]
    fn the_tray_only_start_is_for_the_version_installed() {
        let (_dir, host) = home();
        put(&host, HIDE_AFTER_UPDATE, &format!("{V}\n"));
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::Hidden, None),
            "its version"
        );

        // The setup failed or was cancelled after the old version had gone:
        // it starts as usual, and leaves that version to the user.
        put(&host, HIDE_AFTER_UPDATE, NEWER);
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::None, Some(NEWER))
        );
        assert!(!there(&host, HIDE_AFTER_UPDATE), "removed all the same");
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::None, None),
            "for this run only"
        );

        for empty in ["", " \n"] {
            put(&host, HIDE_AFTER_UPDATE, empty);
            assert_eq!(
                after_update_on(&host, V),
                markers(AfterUpdate::None, None),
                "no version"
            );
            assert!(!there(&host, HIDE_AFTER_UPDATE));
        }

        put(&host, SHOW_AFTER_UPDATE, "");
        put(&host, HIDE_AFTER_UPDATE, &format!(" {NEWER}\r\n"));
        assert_eq!(
            after_update_on(&host, V),
            markers(AfterUpdate::Show, Some(NEWER))
        );
        assert!(!there(&host, SHOW_AFTER_UPDATE));
        assert!(!there(&host, HIDE_AFTER_UPDATE));
    }
}
