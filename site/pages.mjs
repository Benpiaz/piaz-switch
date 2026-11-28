// The site's constants and its page registry, read by build.mjs and indexnow.mjs.
//
// Every page exists in Vietnamese (at the root) and English (under /en/).
// Titles: 30–65 characters, the main keyword first, " — Piaz Switch" at the end.
// Descriptions: 120–160 characters, unique, not a repeat of the title.
// build.test.mjs checks both.

const ORIGIN = "https://openvibecode.dev";
const REPO = "https://github.com/Benpiaz/piaz-switch";
const LATEST = `${REPO}/releases/latest/download/`;

export const SITE = {
  origin: ORIGIN,
  host: "openvibecode.dev",
  name: "Piaz Switch",
  author: {
    name: "Ben Piaz",
    image: "https://github.com/Benpiaz.png",
    twitter: "@benpiazai",
    sameAs: ["https://www.youtube.com/@benpiaz", "https://x.com/benpiazai", "https://github.com/Benpiaz"],
  },
  repo: REPO,
  // The license of the source as it is now (the SoftwareSourceCode node, llms.txt).
  license: `${REPO}/blob/main/LICENSE`,
  // The license a released build shipped under: LICENSE at that release's tag
  // (the SoftwareApplication node, whose softwareVersion comes from CHANGELOG).
  // 0.6.2 and earlier shipped under MIT with the Commons Clause, later releases
  // under the Piaz Switch License, so main/LICENSE is wrong for an older build.
  releaseLicense: (version) => `${REPO}/blob/v${version}/LICENSE`,
  changelog: `${REPO}/blob/main/CHANGELOG.md`,
  releases: `${REPO}/releases`,
  downloads: [
    { label: "Windows 10/11 installer (64-bit)", url: `${LATEST}PiazSwitch-windows-x64-setup.exe` },
    { label: "Windows 10/11 portable zip, with the piaz-switch command line", url: `${LATEST}PiazSwitch-windows-x64-portable.zip` },
    { label: "macOS 11+ for Apple Silicon (.dmg)", url: `${LATEST}PiazSwitch-macos-arm64.dmg` },
    { label: "macOS 11+ for Intel (.dmg)", url: `${LATEST}PiazSwitch-macos-x64.dmg` },
  ],
  icon: `${ORIGIN}/assets/icon.png`,
  screenshots: [`${ORIGIN}/assets/accounts-light.webp`, `${ORIGIN}/assets/usage-light.webp`, `${ORIGIN}/assets/settings-light.webp`],
  ogImage: {
    url: `${ORIGIN}/assets/og.png`,
    width: 1200,
    height: 630,
    alt: {
      vi: "Piaz Switch: đổi tài khoản Claude Code và Codex trong một cú bấm. Miễn phí cho Windows và macOS, làm bởi Ben Piaz.",
      en: "Piaz Switch: switch Claude Code and Codex accounts in one click. Free for Windows and macOS, made by Ben Piaz.",
    },
  },
  locale: { vi: "vi_VN", en: "en_US" },
  app: {
    operatingSystem: "Windows 10, Windows 11, macOS 11 or later",
    description: {
      vi: "App khay hệ thống miễn phí cho Windows và macOS: đổi qua lại các tài khoản Claude Code, Codex, Cursor và Antigravity IDE mà không đăng xuất, và xem hạn mức của từng tài khoản.",
      en: "Free tray and menu bar app for Windows and macOS that switches between Claude Code, Codex, Cursor and Antigravity IDE accounts without signing out and shows each account's limits.",
    },
    featureList: {
      vi: [
        "Đổi tài khoản Claude Code, Codex, Cursor và Antigravity IDE từ khay hệ thống hoặc thanh menu",
        "Hạn mức 5 giờ, tuần hoặc tháng và theo từng model, kèm giờ reset và nhịp dùng",
        "Dòng Tổng tất cả tài khoản cho từng công cụ, cân theo cỡ gói",
        "Tự đổi tài khoản và warm-up cho Claude Code",
        "Token và chi phí ước tính theo giá API, đọc từ log Claude Code và Codex trên máy",
        "Login đã park được mã hoá AES-256-GCM; không server giữ login, số liệu ẩn danh chỉ gửi khi bạn đồng ý",
        "Dòng lệnh piaz-switch",
        "Giao diện tiếng Việt và tiếng Anh, sáng và tối",
      ],
      en: [
        "Switch Claude Code, Codex, Cursor and Antigravity IDE accounts from the tray or menu bar",
        "5-hour, weekly or monthly, and per-model limits with reset times and pace",
        "An All accounts together row for each tool, weighted by plan",
        "Automatic switching and warm-up for Claude Code",
        "Tokens and estimated cost at API prices from local Claude Code and Codex logs",
        "Parked logins encrypted with AES-256-GCM; no server holds them, anonymous statistics only if you agree",
        "The piaz-switch command line",
        "English and Vietnamese interface, light and dark themes",
      ],
    },
    softwareRequirements: {
      vi: "Claude Code, Codex, Cursor hoặc Antigravity IDE",
      en: "Claude Code, Codex, Cursor or Antigravity IDE",
    },
  },
  // The UI words the build puts around generated lists and breadcrumbs.
  words: {
    vi: { home: "Trang chủ", guides: "Hướng dẫn", readGuide: "Đọc hướng dẫn", related: "Đọc thêm các hướng dẫn khác", allGuides: "Tất cả hướng dẫn", breadcrumb: "Đường dẫn" },
    en: { home: "Home", guides: "Guides", readGuide: "Read the guide", related: "Read the other guides", allGuides: "All guides", breadcrumb: "Breadcrumb" },
  },
};

// The guides, in the order the hub, the home page and llms.txt list them.
export const GUIDES = [
  {
    slug: "claude-code-multiple-accounts",
    icon: "i-repeat",
    datePublished: "2026-11-24",
    vi: {
      title: "Đổi tài khoản Claude Code không cần đăng xuất — Piaz Switch",
      description: "Dùng nhiều tài khoản Claude Code (công việc, cá nhân, team) trên một máy: vì sao /login làm mất login cũ và cách park, đổi tài khoản trong một cú bấm.",
      h1: "Cách dùng nhiều tài khoản Claude Code và đổi qua lại không cần đăng xuất",
      breadcrumb: "Nhiều tài khoản Claude Code",
    },
    en: {
      title: "Switch Claude Code Accounts Without Logging Out — Piaz Switch",
      description: "Keep work, personal and team Claude Code accounts on one computer: why /login replaces the login you had, and how to park and swap accounts in one click.",
      h1: "How to use multiple Claude Code accounts and switch without logging out",
      breadcrumb: "Multiple Claude Code accounts",
    },
  },
  {
    slug: "codex-multiple-accounts",
    icon: "i-terminal",
    datePublished: "2026-11-24",
    vi: {
      title: "Đổi qua lại nhiều tài khoản Codex — Piaz Switch",
      description: "Codex lưu login trong ~/.codex/auth.json và codex login thu hồi login bị thay. Cách thêm tài khoản Codex an toàn, đổi qua lại và xem hạn mức của từng cái.",
      h1: "Cách đổi qua lại giữa nhiều tài khoản Codex",
      breadcrumb: "Nhiều tài khoản Codex",
    },
    en: {
      title: "Switch Between Multiple Codex Accounts — Piaz Switch",
      description: "Codex keeps its login in ~/.codex/auth.json, and codex login revokes the one it replaces. How to add Codex accounts safely, swap them and see each one's limits.",
      h1: "How to switch between multiple Codex accounts",
      breadcrumb: "Multiple Codex accounts",
    },
  },
  {
    slug: "claude-code-usage-limits",
    icon: "i-gauge",
    datePublished: "2026-11-24",
    vi: {
      title: "Hạn mức Claude Code: khung 5 giờ và hạn mức tuần — Piaz Switch",
      description: "Phiên 5 giờ bắt đầu từ tin nhắn đầu tiên, hạn mức tuần reset vào giờ cố định của tài khoản. Cách xem bằng /usage và theo dõi mọi tài khoản cùng lúc.",
      h1: "Hạn mức Claude Code: khung 5 giờ, hạn mức tuần và cách xem còn bao nhiêu",
      breadcrumb: "Hạn mức Claude Code",
    },
    en: {
      title: "Claude Code Usage Limits: 5-Hour and Weekly — Piaz Switch",
      description: "The 5-hour session starts with your first message and the weekly limit resets at a fixed time. How to check them with /usage and watch every account at once.",
      h1: "Claude Code usage limits: the 5-hour window, the weekly limit and how to see what's left",
      breadcrumb: "Claude Code usage limits",
    },
  },
  {
    slug: "cursor-multiple-accounts",
    icon: "i-user",
    datePublished: "2026-11-24",
    vi: {
      title: "Nhiều tài khoản Cursor: đổi trong một cú bấm — Piaz Switch",
      description: "Cursor chỉ đọc login lúc khởi động. Cách thêm nhiều tài khoản Cursor, xem gói và mức dùng trong kỳ của từng cái, và đổi khi app tự đóng rồi mở lại Cursor.",
      h1: "Cách dùng nhiều tài khoản Cursor và đổi qua lại trong một cú bấm",
      breadcrumb: "Nhiều tài khoản Cursor",
    },
    en: {
      title: "Multiple Cursor Accounts: Switch in One Click — Piaz Switch",
      description: "Cursor reads its login only when it starts. How to add several Cursor accounts, see each plan and this period's usage, and switch while the app restarts Cursor.",
      h1: "How to use multiple Cursor accounts and switch in one click",
      breadcrumb: "Multiple Cursor accounts",
    },
  },
];

// Every page. `path` is root-absolute and ends in "/" for indexable pages;
// `source` is the page file or layout, relative to site/.
export const PAGES = [
  {
    id: "home",
    type: "home",
    source: "index.html",
    ogType: "website",
    path: { vi: "/", en: "/en/" },
    vi: {
      title: "Đổi tài khoản Claude Code, Codex và Cursor — Piaz Switch",
      description: "App miễn phí cho Windows và macOS khi bạn có nhiều tài khoản Claude Code, Codex, Cursor hay Antigravity: đổi không cần đăng xuất, xem hạn mức từng tài khoản.",
      breadcrumb: SITE.words.vi.home,
    },
    en: {
      title: "Switch Claude Code, Codex & Cursor Accounts — Piaz Switch",
      description: "Free Windows and macOS app for anyone with several Claude Code, Codex, Cursor or Antigravity accounts: switch without signing out, see every account's limits.",
      breadcrumb: SITE.words.en.home,
    },
  },
  {
    id: "guides",
    type: "hub",
    source: "layouts/hub.html",
    ogType: "website",
    path: { vi: "/guides/", en: "/en/guides/" },
    vi: {
      title: "Hướng dẫn dùng nhiều tài khoản Claude Code và Codex — Piaz Switch",
      description: "Bốn hướng dẫn ngắn về nhiều tài khoản Claude Code, Codex và Cursor: đổi tài khoản an toàn, khung 5 giờ, hạn mức tuần và cách xem mỗi tài khoản còn bao nhiêu.",
      breadcrumb: SITE.words.vi.guides,
    },
    en: {
      title: "Claude Code, Codex & Cursor Account Guides — Piaz Switch",
      description: "Four short guides to running several Claude Code, Codex and Cursor accounts: switching safely, the 5-hour window, weekly limits and what each account has left.",
      breadcrumb: SITE.words.en.guides,
    },
  },
  ...GUIDES.map((guide) => ({
    id: guide.slug,
    type: "guide",
    source: "layouts/guide.html",
    article: { vi: `guides/${guide.slug}.vi.html`, en: `guides/${guide.slug}.en.html` },
    ogType: "article",
    datePublished: guide.datePublished,
    path: { vi: `/guides/${guide.slug}/`, en: `/en/guides/${guide.slug}/` },
    vi: guide.vi,
    en: guide.en,
  })),
  {
    id: "privacy",
    type: "doc",
    source: "layouts/doc.html",
    article: { vi: "pages/privacy.vi.html", en: "pages/privacy.en.html" },
    ogType: "article",
    path: { vi: "/quyen-rieng-tu/", en: "/en/privacy/" },
    vi: {
      title: "Quyền riêng tư và số liệu ẩn danh — Piaz Switch",
      description: "Piaz Switch giữ login ngay trên máy bạn. Số liệu sử dụng ẩn danh chỉ được gửi khi bạn đồng ý: gửi gì, không bao giờ gửi gì, cách xem, tắt và xoá dữ liệu.",
      h1: "Quyền riêng tư: Piaz Switch giữ gì trên máy và gửi gì đi",
      breadcrumb: "Quyền riêng tư",
    },
    en: {
      title: "Privacy and Anonymous Usage Statistics — Piaz Switch",
      description: "Piaz Switch keeps your logins on your computer. Anonymous usage statistics are sent only if you agree: what is sent, what never is, and how to see or stop it.",
      h1: "Privacy: what Piaz Switch keeps on your computer and what it sends",
      breadcrumb: "Privacy",
    },
  },
  {
    id: "404",
    type: "404",
    source: "layouts/404.html",
    ogType: "website",
    noindex: true,
    path: { vi: "/404.html", en: "/en/404.html" },
    vi: {
      title: "Không tìm thấy trang (404) — Piaz Switch",
      description: "Trang bạn tìm không có ở openvibecode.dev. Về trang chủ Piaz Switch, xem các hướng dẫn hoặc tải app miễn phí cho Windows và macOS.",
      breadcrumb: "404",
    },
    en: {
      title: "Page Not Found (404) — Piaz Switch",
      description: "The page you asked for isn't on openvibecode.dev. Go back to the Piaz Switch home page, read the guides or download the free app for Windows and macOS.",
      breadcrumb: "404",
    },
  },
];

export const LANGS = ["vi", "en"];

// The 14 pages search engines should index: everything except the 404s.
export function indexablePages() {
  return PAGES.filter((page) => !page.noindex);
}

export function absoluteUrl(path) {
  return ORIGIN + path;
}
