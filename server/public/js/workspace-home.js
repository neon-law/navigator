// Home remembers each person's Focused or Detailed choice in this browser.
// A direct link with an explicit view always wins over the local display preference.
(() => {
  const host = document.querySelector("[data-home-person]");
  if (!host) return;
  const key = "navigator.home.view." + host.dataset.homePerson;
  const url = new URL(location.href);
  try {
    if (!url.searchParams.has("mode") && localStorage.getItem(key) === "detailed") {
      url.searchParams.set("mode", "detailed");
      location.replace(url);
      return;
    }
    host.addEventListener("click", (event) => {
      const button = event.target.closest("button[name=mode]");
      if (!button) return;
      try {
        localStorage.setItem(key, button.value === "detailed" ? "detailed" : "focused");
      } catch { /* The selected view still submits. */ }
    });
  } catch { /* The server-rendered view works without browser storage. */ }
})();
