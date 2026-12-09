// Gravix browser extension: hands links and browser downloads to the Gravix app
// running on this computer (http://127.0.0.1:17892), with the site's cookies so
// downloads that need a login still work.

const GRAVIX = "http://127.0.0.1:17892";
const DEFAULTS = { capture: true, minSizeMb: 1, excludedSites: "" };
// Downloads we re-started in the browser after Gravix refused them; never capture these again.
const passThrough = new Set();

async function settings() {
  return { ...DEFAULTS, ...(await chrome.storage.sync.get(DEFAULTS)) };
}

async function cookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return "";
  }
}

// The site a host belongs to: "takeout-download.usercontent.google.com" -> "google.com".
// shortcut: guesses two-part suffixes (co.uk, com.au) instead of using the public suffix list.
function siteOf(host) {
  const parts = host.split(".");
  const n = parts.length >= 3 && parts[parts.length - 1].length === 2 && parts[parts.length - 2].length <= 3 ? 3 : 2;
  return parts.slice(-n).join(".");
}

// Every cookie of the link's site, with its scope. Logins like Google's bounce the
// download through other hosts of the site (accounts.google.com); Gravix sends each
// cookie only to the hosts it belongs to, as the browser would.
async function cookieList(url) {
  try {
    const cookies = await chrome.cookies.getAll({ domain: siteOf(new URL(url).hostname) });
    return cookies.map(({ name, value, domain, hostOnly, path, secure }) => ({
      name, value, domain, hostOnly, path, secure,
    }));
  } catch {
    return [];
  }
}

/** Send a link to Gravix. Resolves true if Gravix accepted it. */
async function sendToGravix(url, referrer, filename) {
  if (!/^https?:\/\//i.test(url)) return false;
  try {
    const res = await fetch(`${GRAVIX}/add`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        url,
        referrer: referrer || "",
        filename: filename || "",
        cookies: await cookieHeader(url),
        cookieList: await cookieList(url),
        userAgent: navigator.userAgent,
      }),
    });
    return res.ok;
  } catch {
    return false; // Gravix isn't running
  }
}

function hostExcluded(url, excludedSites) {
  let host;
  try {
    host = new URL(url).hostname;
  } catch {
    return true;
  }
  return excludedSites
    .split(/[\s,]+/)
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean)
    .some((site) => host === site || host.endsWith(`.${site}`));
}

// Right-click "Download with Gravix" on links, images, video and audio.
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({
    id: "gravix-download",
    title: "Download with Gravix",
    contexts: ["link", "image", "video", "audio"],
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  const url = info.linkUrl || info.srcUrl;
  if (url && !(await sendToGravix(url, info.pageUrl || tab?.url))) {
    chrome.downloads.download({ url }); // Gravix not running: let the browser do it
  }
});

// Capture downloads the browser starts.
chrome.downloads.onCreated.addListener(async (item) => {
  const url = item.finalUrl || item.url;
  if (passThrough.delete(url)) return;
  const s = await settings();
  if (!s.capture || !/^https?:\/\//i.test(url) || hostExcluded(url, s.excludedSites)) return;
  // Unknown size (-1/0) is captured; known small files stay in the browser.
  if (item.totalBytes > 0 && item.totalBytes < s.minSizeMb * 1024 * 1024) return;

  await chrome.downloads.cancel(item.id).catch(() => {});
  const name = item.filename ? item.filename.split(/[\\/]/).pop() : "";
  if (await sendToGravix(url, item.referrer, name)) {
    chrome.downloads.erase({ id: item.id }).catch(() => {});
  } else {
    passThrough.add(url);
    chrome.downloads.download({ url });
  }
});
