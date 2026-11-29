// A saved view stores a filter and sort on this device. Each visit rechecks matter access.
(() => {
  const host = document.getElementById("saved-matter-views");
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

  function filters(query) {
    const source = new URLSearchParams(query);
    const result = new URLSearchParams();
    for (const field of ["view", "sort", "brand", "label", "status"]) {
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
