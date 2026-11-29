// A saved view stores a filter and sort on this device. Each visit rechecks matter access.
(() => {
  const host = document.getElementById("saved-project-views");
  if (!host) return;
  const key = "navigator.matter-views." + host.dataset.person;
  const form = host.querySelector("form");
  const list = host.querySelector("ul");
  const status = host.querySelector('[role="status"]');
  let views;
  try {
    const saved = JSON.parse(localStorage.getItem(key) || "[]");
    views = Array.isArray(saved) ? saved.filter(item =>
      item && typeof item.name === "string" && typeof item.filters === "string"
    ) : [];
  } catch { return; }

  const starFilter = document.querySelector("#starred-filter input");
  if (starFilter) enableStars(starFilter);

  function enableStars(starFilter) {
    const starKey = "navigator.starred-matters." + host.dataset.person;
    const emptyStars = document.getElementById("starred-empty");
    const rows = Array.from(document.querySelectorAll("[data-project-row]"));
    let stars;
    try {
      const stored = JSON.parse(localStorage.getItem(starKey) || "[]");
      stars = new Set(Array.isArray(stored) ? stored : []);
    } catch { stars = new Set(); }
    function renderStars() {
      for (const row of rows) {
        const selected = stars.has(row.dataset.projectRow);
        row.hidden = starFilter.checked && !selected;
        const button = row.querySelector("[data-star-project]");
        button.hidden = false;
        button.setAttribute("aria-pressed", String(selected));
      }
      emptyStars.hidden = !starFilter.checked || rows.some(row => !row.hidden);
    }
    for (const row of rows) {
      row.querySelector("[data-star-project]").addEventListener("click", () => {
        const id = row.dataset.projectRow;
        const next = new Set(stars);
        if (next.has(id)) next.delete(id); else next.add(id);
        try { localStorage.setItem(starKey, JSON.stringify(Array.from(next))); }
        catch { emptyStars.textContent = "This browser could not save the change."; emptyStars.hidden = false; return; }
        stars = next;
        renderStars();
        if (row.hidden) starFilter.focus();
      });
    }
    starFilter.checked = new URLSearchParams(location.search).get("starred") === "1";
    starFilter.parentElement.hidden = false;
    starFilter.addEventListener("change", () => {
      const url = new URL(location.href);
      if (starFilter.checked) url.searchParams.set("starred", "1"); else url.searchParams.delete("starred");
      history.replaceState(null, "", url);
      renderStars();
    });
    renderStars();
  }

  function filters(query) {
    const source = new URLSearchParams(query);
    const result = new URLSearchParams();
    for (const field of ["view", "sort", "brand", "label", "status", "firm", "starred"]) {
      if (source.get(field)) result.set(field, source.get(field));
    }
    return result.toString();
  }
  function persist(next, message) {
    try {
      localStorage.setItem(key, JSON.stringify(next));
      views = next;
      render();
      status.textContent = message;
    } catch { status.textContent = "This browser could not save the change."; }
  }
  function render() {
    list.replaceChildren();
    for (const view of views) {
      const row = document.createElement("li");
      const link = document.createElement("a");
      const query = filters(view.filters);
      link.href = "/app/projects" + (query ? "?" + query : "");
      link.textContent = view.name;
      const remove = document.createElement("button");
      remove.className = "nav-btn nav-btn--secondary";
      remove.type = "button";
      remove.textContent = "Remove";
      remove.setAttribute("aria-label", "Remove saved view " + view.name);
      remove.addEventListener("click", () => {
        persist(views.filter(item => item !== view), "View removed.");
        form.elements.namedItem("name").focus();
      });
      row.append(link, " ", remove);
      list.append(row);
    }
  }
  render();
  host.hidden = false;
  form.addEventListener("submit", event => {
    event.preventDefault();
    const input = form.elements.namedItem("name");
    const name = input.value.trim();
    if (!name) { input.focus(); return; }
    const next = views.filter(view => view.name !== name);
    next.push({name, filters: filters(location.search)});
    persist(next, "View saved on this device.");
  });
})();
