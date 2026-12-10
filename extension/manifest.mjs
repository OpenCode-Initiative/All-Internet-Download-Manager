// The IDs live only in ids.json, which crates/native-host also reads at build time.
// If a store assigns a different ID, change it there, rebuild the extension and the host.
// `chromiumKey` is the public key that pins the ID in Chromium (the store shows its own
// in the developer dashboard) and must match `chromium`.
import ids from "./ids.json" with { type: "json" };
// The version comes from package.json, which ci/release/set-version.sh sets on release.
import pkg from "./package.json" with { type: "json" };

const icons = {
  16: "icons/16.png",
  32: "icons/32.png",
  48: "icons/48.png",
  128: "icons/128.png",
};

const common = {
  manifest_version: 3,
  name: "__MSG_extName__",
  short_name: "__MSG_extShortName__",
  version: pkg.version,
  description: "__MSG_extDescription__",
  default_locale: "en",
  icons,
  action: { default_title: "__MSG_actionTitle__", default_popup: "popup.html", default_icon: icons },
  options_ui: { page: "options.html", open_in_tab: true },
  permissions: [
    "downloads", // pause, cancel and resume the captured download
    "cookies", // reuse the user's session in the app, only for the downloaded URL
    "contextMenus", // "Download with AIDM" items
    "webRequest", // read only: detect media, POST downloads and the tab of each download
    "storage", // options and service worker state
    "scripting", // collect the tab links when the user asks for them
    "nativeMessaging", // talk to the app
  ],
  // Downloads and media can come from any site, and cookies and webRequest
  // only work on allowed sites.
  host_permissions: ["http://*/*", "https://*/*"],
  content_scripts: [
    {
      matches: ["http://*/*", "https://*/*"],
      js: ["content.js"],
      all_frames: true,
      run_at: "document_start",
    },
  ],
};

export const manifests = {
  chromium: {
    ...common,
    key: ids.chromiumKey,
    minimum_chrome_version: "123",
    background: { service_worker: "background.js" },
  },
  firefox: {
    ...common,
    background: { scripts: ["background.js"] },
    browser_specific_settings: {
      gecko: {
        id: ids.firefox,
        strict_min_version: "140.0",
        // Required by addons.mozilla.org. The data goes only to the AIDM app on the same computer.
        data_collection_permissions: {
          required: ["authenticationInfo", "browsingActivity", "websiteContent"],
        },
      },
    },
  },
};
