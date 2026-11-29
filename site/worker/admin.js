// Ben's dashboard of the anonymous usage statistics: GET /api/telemetry/admin
// is the page, GET /api/telemetry/v1/admin?days=N its numbers (behind
// ADMIN_TOKEN). Every answer is a count over installs, never one install's
// events.

const DAY = 86_400_000;

const field = (name) => `json_extract(props, '$.${name}')`;

/** The numbers for the last `days` days (today included). */
export async function summary(db, days, now = Date.now(), channel = "release") {
  const since = new Date(now - (days - 1) * DAY).toISOString().slice(0, 10);
  const where = "day >= ?1 AND channel = ?2";
  const all = async (sql) => (await db.prepare(sql).bind(since, channel).all()).results;

  const [totals] = await all(`SELECT count(DISTINCT install) AS installs, count(*) AS events FROM events WHERE ${where}`);
  const daily = await all(
    `SELECT day, count(DISTINCT install) AS installs,
            sum(event = 'install.created') AS newInstalls,
            sum(event = 'account.switched' AND ${field("by")} = 'auto') AS autoSwitches,
            sum(event = 'account.switched' AND ${field("by")} = 'manual') AS manualSwitches,
            sum(event = 'quota.limit.hit') AS limitHits
       FROM events WHERE ${where} GROUP BY day ORDER BY day`,
  );

  // Each install's latest start or heartbeat: what it runs on and how it is set up.
  const starts = await all(
    `SELECT app, os, os_major AS osMajor, lang, props FROM (
       SELECT app, os, os_major, lang, props,
              row_number() OVER (PARTITION BY install ORDER BY ts DESC, received_day DESC) AS r
         FROM events WHERE ${where} AND event IN ('app.started', 'app.heartbeat'))
      WHERE r = 1`,
  );
  const count = (rows, key) => {
    const out = {};
    for (const row of rows) {
      const value = key(row);
      const name = value === null || value === undefined ? "unknown" : String(value);
      out[name] = (out[name] || 0) + 1;
    }
    return out;
  };
  const props = starts.map((row) => ({ ...row, ...JSON.parse(row.props || "{}") }));
  const setup = {
    installs: props.length,
    versions: count(props, (r) => r.app),
    os: count(props, (r) => (r.osMajor ? `${r.os} ${r.osMajor}` : r.os)),
    lang: count(props, (r) => r.lang),
    accountsClaude: count(props, (r) => r.accountsClaude),
    accountsCodex: count(props, (r) => r.accountsCodex),
    accountsCursor: count(props, (r) => r.accountsCursor),
    accountsAntigravity: count(props, (r) => r.accountsAntigravity),
    autoSwitch: count(props, (r) => r.autoSwitch),
    autoSwitchAt: count(props.filter((r) => r.autoSwitch), (r) => r.autoSwitchAt),
    useFirst: count(props.filter((r) => r.autoSwitch), (r) => r.useFirst),
    warmUp: count(props, (r) => r.warmUp),
    autostart: count(props, (r) => r.autostart),
  };

  const switches = await all(
    `SELECT ${field("provider")} AS provider, ${field("by")} AS by, coalesce(${field("reason")}, '') AS reason,
            ${field("outcome")} AS outcome, count(*) AS n, count(DISTINCT install) AS installs
       FROM events WHERE ${where} AND event = 'account.switched' GROUP BY 1, 2, 3, 4 ORDER BY n DESC`,
  );
  const autoAt = await all(
    `SELECT ${field("window")} AS window, ${field("atPercent")} AS atPercent, count(*) AS n
       FROM events WHERE ${where} AND event = 'account.switched' AND ${field("by")} = 'auto' AND ${field("reason")} = 'limit'
      GROUP BY 1, 2 ORDER BY 1, 2`,
  );
  // Limits that reset, watched whole by the app: how much of them was used.
  const resets = await all(
    `SELECT provider, plan, window, count(*) AS periods, count(DISTINCT install) AS installs,
            round(avg(peak), 1) AS avgPeak, sum(peak >= 100) AS full, sum(peak < 50) AS underHalf
       FROM (SELECT install, ${field("provider")} AS provider, coalesce(${field("plan")}, 'unknown') AS plan,
                    ${field("window")} AS window, ${field("peak")} AS peak
               FROM events WHERE ${where} AND event = 'quota.window.reset' AND ${field("observed")} = 1)
      GROUP BY 1, 2, 3 ORDER BY periods DESC`,
  );
  const peaks = await all(
    `SELECT ${field("window")} AS window, (${field("peak")} / 10) * 10 AS bucket, count(*) AS n
       FROM events WHERE ${where} AND event = 'quota.window.reset' AND ${field("observed")} = 1
      GROUP BY 1, 2 ORDER BY 1, 2`,
  );
  const hits = await all(
    `SELECT ${field("provider")} AS provider, coalesce(${field("plan")}, 'unknown') AS plan, ${field("window")} AS window,
            count(*) AS n, count(DISTINCT install) AS installs, round(avg(${field("elapsedShare")}), 0) AS avgElapsed
       FROM events WHERE ${where} AND event = 'quota.limit.hit' GROUP BY 1, 2, 3 ORDER BY n DESC`,
  );
  const hitHours = await all(
    `SELECT substr(ts, 12, 2) AS hour, count(*) AS n FROM events WHERE ${where} AND event = 'quota.limit.hit' GROUP BY 1 ORDER BY 1`,
  );
  const snapshots = await all(
    `SELECT ${field("provider")} AS provider, coalesce(${field("plan")}, 'unknown') AS plan, count(*) AS n,
            count(DISTINCT install || ':' || ${field("slot")}) AS accounts,
            round(avg(${field("fiveHour")}), 1) AS fiveHour, round(avg(${field("week")}), 1) AS week,
            round(avg(${field("weekModel")}), 1) AS weekModel, round(avg(${field("month")}), 1) AS month
       FROM events WHERE ${where} AND event = 'quota.snapshot' GROUP BY 1, 2 ORDER BY accounts DESC`,
  );
  const failures = await all(
    `SELECT ${field("provider")} AS provider, ${field("kind")} AS kind, count(*) AS n, count(DISTINCT install) AS installs
       FROM events WHERE ${where} AND event = 'quota.read.failed' GROUP BY 1, 2 ORDER BY n DESC`,
  );
  const accounts = await all(
    `SELECT event, ${field("provider")} AS provider, coalesce(${field("via")}, '') AS via, coalesce(${field("plan")}, '') AS plan,
            coalesce(${field("outcome")}, '') AS outcome, count(*) AS n
       FROM events WHERE ${where} AND event IN ('account.added', 'account.removed', 'login.renewed', 'warmup.ran')
      GROUP BY 1, 2, 3, 4, 5 ORDER BY n DESC`,
  );
  const features = await all(
    `SELECT ${field("feature")} AS feature, count(DISTINCT install) AS installs
       FROM events WHERE ${where} AND event = 'feature.used' GROUP BY 1 ORDER BY installs DESC`,
  );
  return { days, since, channel, generatedAt: new Date(now).toISOString(), totals, daily, setup, switches, autoAt, resets, peaks, hits, hitHours, snapshots, failures, accounts, features };
}

/** The dashboard page: it asks for the token, keeps it only in the page's own
 * memory (never in storage another page of this site could read), then draws
 * the numbers. `nonce` lets its script run under the page's CSP. */
export function page(nonce = "") {
  return `<!doctype html>
<html lang="vi">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Piaz Switch · Số liệu</title>
<style>
:root { --bg:#f5f5f7; --card:#fff; --ink:#1d1d1f; --ink2:#6e6e73; --line:#e5e5ea; --accent:#0071e3; --bar:#0a84ff33; }
@media (prefers-color-scheme: dark) { :root { --bg:#1c1c1e; --card:#2c2c2e; --ink:#f5f5f7; --ink2:#a1a1a6; --line:#3a3a3c; --accent:#409cff; --bar:#409cff44; } }
* { box-sizing: border-box; }
body { margin:0; background:var(--bg); color:var(--ink); font:14px/1.45 -apple-system, "Segoe UI", system-ui, sans-serif; }
main { max-width:1100px; margin:0 auto; padding:20px 16px 60px; }
header { display:flex; flex-wrap:wrap; gap:12px; align-items:center; justify-content:space-between; margin-bottom:16px; }
h1 { font-size:20px; margin:0; }
h2 { font-size:15px; margin:0 0 4px; }
p.note { color:var(--ink2); margin:0 0 10px; font-size:13px; }
.grid { display:grid; grid-template-columns:repeat(auto-fit, minmax(320px, 1fr)); gap:14px; }
.card { background:var(--card); border:1px solid var(--line); border-radius:12px; padding:14px 16px; overflow-x:auto; }
.kpis { display:grid; grid-template-columns:repeat(auto-fit, minmax(150px, 1fr)); gap:14px; margin-bottom:14px; }
.kpi b { display:block; font-size:24px; }
.kpi span { color:var(--ink2); font-size:12px; }
table { width:100%; border-collapse:collapse; font-size:13px; }
th, td { text-align:left; padding:5px 6px; border-bottom:1px solid var(--line); white-space:nowrap; }
th { color:var(--ink2); font-weight:500; }
td.num, th.num { text-align:right; font-variant-numeric:tabular-nums; }
.bar { position:relative; }
.bar i { position:absolute; inset:3px auto 3px 0; background:var(--bar); border-radius:3px; }
.bar span { position:relative; }
select, button, input { font:inherit; padding:6px 10px; border-radius:8px; border:1px solid var(--line); background:var(--card); color:var(--ink); }
button { background:var(--accent); color:#fff; border:0; cursor:pointer; }
#login { max-width:420px; margin:80px auto; }
#login input { width:100%; margin:10px 0; }
.empty { color:var(--ink2); }
</style>
</head>
<body>
<main>
  <section id="login" class="card" hidden>
    <h2>Số liệu Piaz Switch</h2>
    <p class="note">Nhập ADMIN_TOKEN. Trang không lưu nó lại: tải lại trang là phải nhập lại (trình duyệt có thể nhớ giúp như một mật khẩu).</p>
    <form id="login-form"><input type="text" name="username" value="admin" autocomplete="username" hidden><input id="token" name="password" type="password" autocomplete="current-password" placeholder="ADMIN_TOKEN"><button>Xem</button></form>
  </section>
  <div id="board" hidden>
    <header>
      <h1>Số liệu ẩn danh Piaz Switch</h1>
      <div>
        <select id="days"><option value="1">Hôm nay</option><option value="7">7 ngày</option><option value="30" selected>30 ngày</option><option value="90">90 ngày</option></select>
        <select id="channel"><option value="release">Bản phát hành</option><option value="dev">Bản dev</option></select>
        <button id="logout" type="button">Thoát</button>
      </div>
    </header>
    <div id="content"></div>
  </div>
</main>
<script nonce="${nonce}">
const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const fmt = (n) => (n === null || n === undefined ? "–" : typeof n === "number" ? n.toLocaleString("vi-VN") : esc(n));
let token = "";
// Older versions of this page kept it in sessionStorage; take it out.
try { sessionStorage.removeItem("token"); } catch {}

function table(rows, columns, empty = "Chưa có dữ liệu") {
  if (!rows || !rows.length) return '<p class="empty">' + empty + "</p>";
  const max = {};
  for (const c of columns) if (c.bar) max[c.key] = Math.max(1, ...rows.map((r) => Number(r[c.key]) || 0));
  return "<table><thead><tr>" + columns.map((c) => '<th class="' + (c.num || c.bar ? "num" : "") + '">' + esc(c.label) + "</th>").join("") + "</tr></thead><tbody>" +
    rows.map((r) => "<tr>" + columns.map((c) => {
      const v = r[c.key];
      if (c.bar) return '<td class="num bar"><i style="width:' + Math.round(((Number(v) || 0) / max[c.key]) * 100) + '%"></i><span>' + fmt(v) + "</span></td>";
      return '<td class="' + (c.num ? "num" : "") + '">' + fmt(v) + "</td>";
    }).join("") + "</tr>").join("") + "</tbody></table>";
}
const dist = (obj) => Object.entries(obj || {}).sort((a, b) => b[1] - a[1]).map(([k, n]) => ({ k, n }));
const distTable = (obj, label) => table(dist(obj), [{ key: "k", label }, { key: "n", label: "Bản cài", bar: true }]);
const card = (title, note, body) => '<section class="card"><h2>' + esc(title) + "</h2>" + (note ? '<p class="note">' + esc(note) + "</p>" : "") + body + "</section>";

function draw(d) {
  const sum = (key) => d.daily.reduce((a, r) => a + (r[key] || 0), 0);
  $("content").innerHTML =
    '<div class="kpis">' +
    [["Bản cài hoạt động", d.totals.installs], ["Bản cài mới", sum("newInstalls")], ["Lần tự đổi", sum("autoSwitches")], ["Lần đổi tay", sum("manualSwitches")], ["Lần chạm 100%", sum("limitHits")], ["Sự kiện", d.totals.events]]
      .map(([l, v]) => '<div class="card kpi"><b>' + fmt(v) + "</b><span>" + esc(l) + "</span></div>").join("") +
    "</div>" +
    '<div class="grid">' +
    card("Theo ngày", "Bản cài hoạt động, bản cài mới, số lần đổi và chạm giới hạn mỗi ngày (UTC).",
      table(d.daily, [{ key: "day", label: "Ngày" }, { key: "installs", label: "Hoạt động", bar: true }, { key: "newInstalls", label: "Mới", num: true }, { key: "autoSwitches", label: "Tự đổi", num: true }, { key: "manualSwitches", label: "Đổi tay", num: true }, { key: "limitHits", label: "Chạm 100%", num: true }])) +
    card("Quota dùng tới đâu trước khi reset", "Chỉ những chu kỳ app theo dõi trọn. avgPeak = % trung bình đã dùng; full = số chu kỳ dùng hết 100%.",
      table(d.resets, [{ key: "provider", label: "Công cụ" }, { key: "plan", label: "Gói" }, { key: "window", label: "Giới hạn" }, { key: "periods", label: "Chu kỳ", num: true }, { key: "avgPeak", label: "TB % dùng", bar: true }, { key: "full", label: "Hết 100%", num: true }, { key: "underHalf", label: "Dưới 50%", num: true }])) +
    card("Phân bố % dùng khi reset", "Theo nhóm 10%.", table(d.peaks, [{ key: "window", label: "Giới hạn" }, { key: "bucket", label: "% dùng ≥", num: true }, { key: "n", label: "Chu kỳ", bar: true }])) +
    card("Chạm 100%", "avgElapsed = trung bình đã qua bao nhiêu % chu kỳ thì hết.",
      table(d.hits, [{ key: "provider", label: "Công cụ" }, { key: "plan", label: "Gói" }, { key: "window", label: "Giới hạn" }, { key: "n", label: "Lần", bar: true }, { key: "installs", label: "Bản cài", num: true }, { key: "avgElapsed", label: "TB % chu kỳ", num: true }])) +
    card("Giờ hay chạm 100% (UTC)", "Cộng 7 để ra giờ Việt Nam.", table(d.hitHours, [{ key: "hour", label: "Giờ" }, { key: "n", label: "Lần", bar: true }])) +
    card("Quota trung bình theo gói", "Từ ảnh chụp 3 giờ/lần của mỗi tài khoản.",
      table(d.snapshots, [{ key: "provider", label: "Công cụ" }, { key: "plan", label: "Gói" }, { key: "accounts", label: "Tài khoản", num: true }, { key: "fiveHour", label: "5 giờ %", bar: true }, { key: "week", label: "Tuần %", bar: true }, { key: "weekModel", label: "Tuần model %", num: true }, { key: "month", label: "Tháng %", num: true }])) +
    card("Đổi tài khoản", "", table(d.switches, [{ key: "provider", label: "Công cụ" }, { key: "by", label: "Ai đổi" }, { key: "reason", label: "Lý do" }, { key: "outcome", label: "Kết quả" }, { key: "n", label: "Lần", bar: true }, { key: "installs", label: "Bản cài", num: true }])) +
    card("Tự đổi ở mức bao nhiêu %", "", table(d.autoAt, [{ key: "window", label: "Giới hạn" }, { key: "atPercent", label: "%", num: true }, { key: "n", label: "Lần", bar: true }])) +
    card("Số tài khoản mỗi bản cài · Claude Code", "", distTable(d.setup.accountsClaude, "Tài khoản")) +
    card("Số tài khoản mỗi bản cài · Codex", "", distTable(d.setup.accountsCodex, "Tài khoản")) +
    card("Số tài khoản mỗi bản cài · Cursor", "", distTable(d.setup.accountsCursor, "Tài khoản")) +
    card("Số tài khoản mỗi bản cài · Antigravity", "", distTable(d.setup.accountsAntigravity, "Tài khoản")) +
    card("Tự đổi tài khoản", "Bật hay không, và ngưỡng của người bật.", distTable(d.setup.autoSwitch, "Bật") + distTable(d.setup.autoSwitchAt, "Ngưỡng %") + distTable(d.setup.useFirst, "Ưu tiên")) +
    card("Thêm, xoá, gia hạn, warm-up", "", table(d.accounts, [{ key: "event", label: "Sự kiện" }, { key: "provider", label: "Công cụ" }, { key: "via", label: "Cách" }, { key: "plan", label: "Gói" }, { key: "outcome", label: "Kết quả" }, { key: "n", label: "Lần", bar: true }])) +
    card("Đọc usage lỗi", "Mỗi loại tối đa 6 giờ một lần mỗi bản cài.", table(d.failures, [{ key: "provider", label: "Công cụ" }, { key: "kind", label: "Loại" }, { key: "n", label: "Lần", bar: true }, { key: "installs", label: "Bản cài", num: true }])) +
    card("Tính năng", "Số bản cài đã dùng.", table(d.features, [{ key: "feature", label: "Tính năng" }, { key: "installs", label: "Bản cài", bar: true }])) +
    card("Phiên bản", "", distTable(d.setup.versions, "Phiên bản")) +
    card("Hệ điều hành", "", distTable(d.setup.os, "OS")) +
    card("Ngôn ngữ", "", distTable(d.setup.lang, "Ngôn ngữ")) +
    "</div>" +
    '<p class="note">Từ ' + esc(d.since) + " · tạo lúc " + esc(d.generatedAt) + "</p>";
}

async function load() {
  const res = await fetch("/api/telemetry/v1/admin?days=" + $("days").value + "&channel=" + $("channel").value, { headers: { authorization: "Bearer " + token } });
  if (res.status === 401) return logout();
  if (!res.ok) { $("content").textContent = "Lỗi " + res.status; return; }
  draw(await res.json());
}
function show() { $("login").hidden = Boolean(token); $("board").hidden = !token; if (token) load(); }
function logout() { token = ""; show(); }
$("login-form").addEventListener("submit", (e) => { e.preventDefault(); token = $("token").value.trim(); show(); });
$("days").addEventListener("change", load);
$("channel").addEventListener("change", load);
$("logout").addEventListener("click", logout);
show();
</script>
</body>
</html>`;
}
