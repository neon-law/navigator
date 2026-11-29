// A direct link with an explicit view always wins over the local display preference.
(() => {
  const form = document.querySelector("form[data-home-person]");
  if (!form) return;
  const mode = form.elements.namedItem("mode");
  const key = "navigator.home.view." + form.dataset.homePerson;
  const url = new URL(location.href);
  try {
    if (!url.searchParams.has("mode") && localStorage.getItem(key) === "detailed") {
      url.searchParams.set("mode", "detailed");
      location.replace(url);
      return;
    }
    form.addEventListener("submit", () => {
      try {
        localStorage.setItem(key, mode.value === "detailed" ? "detailed" : "focused");
      } catch { /* The selected view still submits. */ }
    });
  } catch { /* The server-rendered view works without browser storage. */ }
})();
