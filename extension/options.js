const DEFAULTS = { capture: true, minSizeMb: 1, excludedSites: "" };
const $ = (id) => document.getElementById(id);

async function load() {
  const s = await chrome.storage.sync.get(DEFAULTS);
  $("capture").checked = s.capture;
  $("minSizeMb").value = s.minSizeMb;
  $("excludedSites").value = s.excludedSites;

  // Tell the user whether the Gravix app is reachable.
  try {
    const res = await fetch("http://127.0.0.1:17892/ping");
    $("status").textContent = res.ok ? "Connected to Gravix." : "Gravix didn't answer.";
  } catch {
    $("status").textContent = "Gravix isn't running. Downloads stay in the browser until it is.";
  }
}

function save() {
  chrome.storage.sync.set({
    capture: $("capture").checked,
    minSizeMb: Math.max(0, Number($("minSizeMb").value) || 0),
    excludedSites: $("excludedSites").value,
  });
}

for (const id of ["capture", "minSizeMb", "excludedSites"]) {
  $(id).addEventListener("change", save);
}
load();
