// Updates: the banner on Accounts, the dot on Settings, Settings' Updates
// group and the dialog that installs a new version. The app looks for one,
// downloads it, checks its signature and installs it; this page only shows
// where that stands and asks for it when the user has to.
"use strict";

const update = {
  view: null, // what the app last said: current, available, stage, installing…
  checking: false,
  error: null, // why the last Check Now failed
  progress: null, // { done, total } while a download is under way
  wanted: false, // the dialog was asked for before the first view came
};

ICONS.download =
  '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v11M7 10.5l5 5 5-5"/><path d="M5 19.5h14"/></svg>';

// What is kept per version: the banner dismissed, the dialog offered. Kept
// locally; when storage can't be used, for this run only.
const updateMemory = {};

function recall(key) {
  if (key in updateMemory) return updateMemory[key];
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function remember(key, value) {
  updateMemory[key] = value;
  try {
    localStorage.setItem(key, value);
  } catch {
    // Kept for this run.
  }
}

/** The version on offer, while it isn't being installed. */
function offeredVersion() {
  const v = update.view;
  return v && v.available && !v.installing ? v.available.version : null;
}

/** The version on offer installs with nobody there: this copy can replace
 * itself without an administrator's password, and that is turned on. */
function installsByItself(v) {
  return v.canInstall && v.autoCapable && v.autoInstall;
}

/** Only the user can install the version on offer: nothing will by itself. */
function needsUser(v) {
  return !installsByItself(v) || v.stage === "failed";
}

/** How far the download under way is, in percent, when its size is known. */
function downloadPercent() {
  const p = update.progress;
  return p && p.total ? Math.min(100, Math.floor((p.done / p.total) * 100)) : null;
}

/** Draw again whatever shows the update: the sidebar, Accounts, Settings
 * and the update dialog. Not in the middle of a click, which it would
 * swallow: then once the click ends. */
function renderUpdate() {
  drawAfterPress(drawUpdate);
}

function drawUpdate() {
  const focusKey = focusKeyOf(document.activeElement);
  renderNav();
  refocus(document.getElementById("sidebar"), focusKey);
  if (pane === "settings" || pane === "accounts") renderPane();
  drawUpdateDialog();
}

function drawUpdateDialog() {
  if (dialog && dialog.type === "update") renderDialog();
}

/** A download's progress, shown without drawing Settings again: a menu
 * open there stays open. The dialog changes with it only while it shows
 * the progress; otherwise its buttons stay as they are under the pointer. */
function showProgress() {
  if (dialog && dialog.type === "update" && dialog.busy) drawAfterPress(drawUpdateDialog);
  const status = document.querySelector("[data-update-status]");
  if (status) status.textContent = updateStatus();
}

async function checkForUpdate() {
  if (update.checking) return;
  update.checking = true;
  update.error = null;
  renderUpdate();
  try {
    const view = await invoke("check_for_update");
    if (!update.view || view.serial > update.view.serial) update.view = view;
  } catch (error) {
    update.error = error;
  } finally {
    update.checking = false;
    renderUpdate();
  }
}

/** CHANGELOG.md's section as plain text: headings, bullets and emphasis
 * without their Markdown marks. */
function plainNotes(notes) {
  return notes
    .replace(/^#+\s*/gm, "")
    .replace(/^(\s*)[-*] /gm, "$1• ")
    .replace(/\*\*(.+?)\*\*/g, "$1")
    .replace(/`([^`]+)`/g, "$1");
}

/** The update dialog, however it was asked for; one already open stays as
 * it is. Opening it counts as offering the version, and the user has seen
 * it: no notification says it is out. */
function openUpdate() {
  const v = update.view;
  if (!v) {
    update.wanted = true;
    return;
  }
  if (!v.available) return;
  if (!(dialog && dialog.type === "update")) openDialog({ type: "update", error: null });
  if (dialog && dialog.type === "update") {
    const version = v.available.version;
    remember("updateOffered", version);
    invoke("update_seen", { version }).catch(() => {});
  }
}

/** Shortly after the window comes up, the dialog opens by itself once per
 * version, when only the user can install it and nothing else is open. */
function offerUpdate() {
  const v = update.view;
  if (!v || !v.available || v.installing || !needsUser(v) || dialog) return;
  if (recall("updateOffered") === v.available.version) return;
  openUpdate();
}

/** The callout at the top of Accounts while a new version is on offer. */
function updateBanner() {
  const version = offeredVersion();
  if (!version || recall("updateBannerHidden") === version) return null;
  const v = update.view;
  const youHave = t("updateYouHave", { current: v.current });
  const auto = installsByItself(v);
  let title, lines, action;
  if (!v.canInstall) {
    title = t("updateTitle", { version });
    lines = [youHave, t("updateBannerPortable")];
    action = { title: t("updateDownload"), run: () => invoke("open_releases").catch(() => {}) };
  } else if (auto && v.stage === "downloading") {
    title = t("updateBannerDownloading", { version });
    lines = [t("updateBannerAuto")];
    action = { title: t("updateInstallNow"), run: openUpdate };
  } else if (auto && v.stage === "ready") {
    title = t("updateBannerReady", { version });
    lines = [t("updateBannerAuto")];
    action = { title: t("updateRestart"), run: openUpdate };
  } else {
    // Left to the user, or the automatic update didn't finish, or its
    // download hasn't started yet.
    title = t("updateTitle", { version });
    lines = v.stage === "failed" ? [youHave, t("updateBannerFailed")] : [youHave];
    if (v.installTo) lines.push(t("updateBannerMove", { folder: v.installTo }));
    action = { title: t("updateButton"), run: openUpdate };
  }
  return noticeRow({
    // By version alone: it changes in place as the download goes on, and
    // animates in only for a new version.
    key: `update:${version}`,
    kind: "info",
    icon: "download",
    title,
    lines,
    actions: [action],
    dismissible: true,
    onDismiss: () => {
      remember("updateBannerHidden", version);
      renderPane();
    },
  });
}

/** The dot on the Settings item while a new version is on offer, with its
 * words for screen readers. */
function updateDot() {
  if (!offeredVersion()) return null;
  return [h("span", { class: "nav-dot", "aria-hidden": "true" }), h("span", { class: "sr-only", text: t("updateAvailableSr") })];
}

/** The status line of Settings' Updates group. */
function updateStatus() {
  const v = update.view;
  const found = v.available;
  if (update.checking) return t("updateChecking");
  if (found && v.stage === "downloading") {
    const percent = downloadPercent();
    return percent === null ? t("updateStageDownloading", { version: found.version }) : t("updateStageDownloadingPercent", { version: found.version, percent });
  }
  if (found && v.stage === "ready" && installsByItself(v)) return t("updateStageReady", { version: found.version });
  if (found) return t("updateFound", { version: found.version });
  if (v.checkedAt) return t("updateNone");
  return t("updateNotChecked");
}

/** The Updates group in Settings. */
function updateGroup() {
  const v = update.view;
  if (!v) return null;
  const found = v.available;
  const help = update.error
    ? t("updateCheckFailed")
    : v.checkedAt && !update.checking
      ? t("updateCheckedAt", { time: clockTime(v.checkedAt) })
      : null;
  const action = found
    ? keyed(button(v.canInstall ? t("updateButton") : t("updateDownload"), openUpdate, "primary compact"), "update")
    : keyed(h("button", { class: "button compact", disabled: update.checking, onclick: checkForUpdate }, t("updateCheckNow")), "update-check");
  // A copy that can't replace itself, or only with an administrator's
  // password, is updated by the user: the switch shows off and can't be
  // turned on.
  const autoInstall = toggle(
    v.autoCapable && v.autoInstall,
    t("updateAutoInstall"),
    () => invoke("set_auto_update", { on: !v.autoInstall }).catch((error) => openAlert(t("couldntChange"), errorText(error))),
    "update-auto-install",
  );
  autoInstall.disabled = !v.autoCapable;
  const autoInstallHelp = !v.canInstall
    ? t("updateAutoInstallPortable")
    : v.installTo
      ? t("updateAutoInstallMove", { folder: v.installTo })
      : !v.autoCapable
        ? t("updateAutoInstallAdmin")
        : t("updateAutoInstallHelp");
  return h(
    "section",
    { class: "group" },
    h("h2", { class: "group-head", text: t("updates") }),
    h(
      "div",
      { class: "panel" },
      h(
        "div",
        { class: "setting-row" },
        h("div", null, h("div", { class: "setting-name", text: t("updateAuto") }), h("p", { class: "help", text: t("updateAutoHelp") })),
        toggle(v.autoCheck, t("updateAuto"), () => invoke("set_check_updates", { on: !v.autoCheck }).catch((error) => openAlert(t("couldntChange"), errorText(error))), "update-auto"),
      ),
      h(
        "div",
        { class: "setting-row" + (v.autoCapable ? "" : " muted") },
        h("div", null, h("div", { class: "setting-name", text: t("updateAutoInstall") }), h("p", { class: "help", text: autoInstallHelp })),
        autoInstall,
      ),
      h(
        "div",
        { class: "setting-row" },
        h(
          "div",
          { role: "status" },
          h("div", { class: "setting-name", "data-update-status": true, text: updateStatus() }),
          help ? h("p", { class: "help" + (update.error ? " invalid" : ""), text: help, title: update.error ? errorText(update.error) : null }) : null,
        ),
        action,
      ),
    ),
  );
}

DIALOGS.update = function () {
  const d = dialog;
  const v = update.view;
  const found = v && v.available;
  if (!found) {
    // Installed elsewhere, or withdrawn while the dialog was up.
    return [sheetHead(t("updateNone"), null), buttons(h("span", { class: "spacer" }), keyed(button(t("ok"), closeDialog, "primary"), "primary"))];
  }
  // Busy from the click on, before the app says it is installing.
  const busy = v.installing || d.starting;
  d.busy = busy; // Escape leaves it alone while installing
  const run = async () => {
    if (!v.canInstall) {
      invoke("open_releases").catch(() => {});
      closeDialog();
      return;
    }
    d.error = null;
    // What failed in the background is tried again: its failure goes.
    d.retried = true;
    d.starting = true;
    // A download already under way goes on, and its progress with it.
    if (v.stage !== "downloading") update.progress = null;
    renderDialog();
    try {
      // Returns only on failure; on success the app restarts.
      await invoke("install_update");
    } catch (error) {
      d.error = error;
    }
    d.starting = false;
    renderDialog();
  };
  let progress = null;
  if (busy) {
    // Downloaded already, the bytes go straight to the installer.
    const ready = v.stage === "ready";
    const percent = ready ? 100 : downloadPercent();
    const text = percent !== null && percent >= 100 ? t("updateInstalling") : percent !== null ? t("updateDownloading", { percent }) : t("updateStarting");
    // Set through the style object: the page's CSP refuses style attributes.
    const fill = h("div", { class: "bar-fill" });
    fill.style.width = `${percent === null ? 4 : percent}%`;
    progress = h(
      "div",
      { class: "update-progress" },
      h("div", { class: "bar", role: "progressbar", "aria-label": text, "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": percent === null ? null : String(percent) }, fill),
      h("p", { class: "hint", text }),
    );
  }
  const message = !v.canInstall ? "updatePortable" : v.stage === "ready" ? "updateReadyMessage" : "updateMessage";
  // A download or install that failed in the background shows here until
  // Install is pressed again.
  const failure = d.error || (!d.retried && v.stage === "failed" ? v.failure : null);
  return [
    sheetHead(t("updateTitle", { version: found.version }), t(message, { current: v.current }), { tone: "accent", icon: "download" }),
    // A Mac copy that can't replace itself installs in Applications.
    v.canInstall && v.installTo ? h("p", { class: "hint", text: t("updateMoveNote", { folder: v.installTo }) }) : null,
    found.notes ? h("div", { class: "update-notes", tabindex: "0", "aria-label": t("updateNotes") }, plainNotes(found.notes)) : null,
    progress,
    failureBox(t("updateFailed"), failure),
    buttons(
      h("span", { class: "spacer" }),
      keyed(h("button", { class: "button", disabled: busy, onclick: closeDialog }, t("later")), "cancel"),
      keyed(h("button", { class: "button primary", disabled: busy, onclick: run, "data-autofocus": true }, v.canInstall ? t("updateInstall") : t("updateDownload")), "primary"),
    ),
  ];
};

async function startUpdates() {
  await listen("update", (view) => {
    // Views can arrive out of order; an older one never replaces a newer.
    if (update.view && view.serial < update.view.serial) return;
    // A look that worked since clears the last failed one.
    if (update.error && view.checkedAt && (!update.view || view.checkedAt !== update.view.checkedAt)) update.error = null;
    update.view = view;
    // Progress belongs to a download under way, in the background or for
    // the dialog.
    if (!view.installing && view.stage !== "downloading") update.progress = null;
    renderUpdate();
  });
  await listen("update-progress", (progress) => {
    update.progress = progress;
    showProgress();
  });
  // Asked for along with the window, a dialog is open by now, and this
  // leaves it alone.
  await listen("window-shown", () => setTimeout(offerUpdate, 600));
  const first = await invoke("update_status");
  if (!update.view || first.serial > update.view.serial) update.view = first;
  renderUpdate();
  if (update.wanted) {
    update.wanted = false;
    openUpdate();
  }
}

startUpdates();
