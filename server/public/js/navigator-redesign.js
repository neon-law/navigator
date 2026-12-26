// The redesigned shell's menus (the prototype's popovers), its phone drawer, and the home greeting.
// First-party and same-origin. Every menu item is a plain link, so the page still works without this script.
(() => {
  "use strict";
  let pop = null;
  let opener = null;
  const overlay = () => document.getElementById("overlay");
  const shell = () => document.getElementById("shell");
  const compactKey = "navigator.compact-sidebar";
  const desktop = matchMedia("(width > 860px)");

  function sidebarMode(compact) {
    shell()?.classList.toggle("nav-compact", compact);
    const toggle = shell()?.querySelector("[data-act=nav-compact]");
    if (toggle) {
      toggle.disabled = !desktop.matches;
      toggle.setAttribute("aria-pressed", String(compact && desktop.matches));
    }
  }

  function restoreSidebarMode() {
    let compact = false;
    try { compact = localStorage.getItem(compactKey) === "true"; } catch { /* Use the full sidebar. */ }
    sidebarMode(compact);
  }

  function closeAll() {
    if (pop) { pop.classList.remove("popover"); if (pop.matches(":popover-open")) pop.hidePopover(); pop = null; }
    shell()?.classList.remove("nav-open");
    const o = overlay();
    if (o) o.hidden = true;
    document.querySelectorAll("[data-pop][aria-expanded=true]").forEach((b) => b.setAttribute("aria-expanded", "false"));
  }

  // Each menu is a native popover its trigger opens without this script; here it opens anchored
  // like the prototype's popover(): under the anchor, kept on screen.
  function open(anchor, menu) {
    closeAll();
    pop = menu;
    pop.classList.add("popover");
    pop.setAttribute("role", "menu");
    pop.showPopover();
    const align = anchor.closest(".sidebar") ? "left" : "right";
    const r = anchor.getBoundingClientRect();
    const w = pop.offsetWidth;
    const h = pop.offsetHeight;
    let left = align === "right" ? r.right - w : r.left;
    left = Math.max(8, Math.min(left, innerWidth - w - 8));
    let top = r.bottom + 6;
    if (top + h > innerHeight - 8) top = Math.max(8, r.top - h - 6);
    pop.style.left = left + "px";
    pop.style.top = top + "px";
    anchor.setAttribute("aria-expanded", "true");
    opener = anchor;
    pop.querySelector("a,button")?.focus();
  }

  document.addEventListener("click", (event) => {
    const trigger = event.target.closest("[data-pop]");
    if (trigger) {
      const menu = document.getElementById(trigger.dataset.pop);
      if (menu) {
        // Cancels the native popovertarget toggle; this layer places the menu instead.
        event.preventDefault();
        if (pop && trigger.getAttribute("aria-expanded") === "true") closeAll();
        else open(trigger, menu);
        return;
      }
    }
    const compact = event.target.closest("[data-act=nav-compact]");
    if (compact && desktop.matches) {
      closeAll();
      const next = !shell()?.classList.contains("nav-compact");
      sidebarMode(next);
      try { localStorage.setItem(compactKey, String(next)); } catch { /* Keep the current page's choice. */ }
      return;
    }
    const drawer = event.target.closest("[data-act=nav-open]");
    if (drawer) {
      event.preventDefault();
      closeAll();
      opener = drawer;
      shell()?.classList.add("nav-open");
      shell()?.querySelector(".sidebar nav a")?.focus();
      const o = overlay();
      if (o) o.hidden = false;
      return;
    }
    if (pop && !event.target.closest(".popover")) closeAll();
    if (event.target === overlay()) closeAll();
    // An agenda row opens its item, except where the click lands on its check circle or a link.
    const item = event.target.closest(".item[data-href], tr[data-href], .dt-row[data-href]");
    // Only controls inside the row count: a document row itself sits inside its folder's <details>.
    const control = event.target.closest("a, button, form, details");
    if (item && !(control && item.contains(control))) window.location.href = item.dataset.href;
  });
  // A checked-off task returns to this same Home view, filters included.
  document.addEventListener("submit", (event) => {
    const back = event.target.querySelector("[data-return-here]");
    if (back) back.value = location.pathname + location.search;
  });
  // Start timer: the menu's form posts to the chosen matter's own timer address.
  document.addEventListener("submit", (event) => {
    const form = event.target.closest("form[data-timer-start]");
    if (!form) return;
    const code = form.querySelector("[data-timer-matter]")?.value;
    if (!code) { event.preventDefault(); return; }
    form.action = "/app/projects/" + encodeURIComponent(code) + "/timer/start";
  });
  // The matter switcher on Deadlines and Timeline moves to the chosen matter as soon as it is picked.
  document.addEventListener("change", (event) => {
    const select = event.target.closest("select[data-matter-switch]");
    if (select && select.form) select.form.submit();
  });
  // Checking off a deadline or task happens in place, as in the prototype: the row turns done where it sits, the counts
  // drop, and a toast offers Undo for a few minutes. Every page reads the same records, so Home, Calendar, Deadlines,
  // Tasks and the matter all show it done from then on, and the Deadline mirror updates the matter's Google Calendar.
  // Without JavaScript the same form posts and returns to this page.
  function toastRegion() {
    let region = document.getElementById("toast");
    if (!region) {
      region = document.createElement("div");
      region.id = "toast";
      region.setAttribute("role", "status");
      region.setAttribute("aria-live", "polite");
      document.body.appendChild(region);
    }
    return region;
  }
  function toast(message, undo) {
    const el = document.createElement("div");
    el.className = "toast";
    const text = document.createElement("span");
    text.textContent = message;
    el.appendChild(text);
    if (undo) {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = "Undo";
      button.addEventListener("click", () => { el.remove(); undo(); });
      el.appendChild(button);
    }
    toastRegion().appendChild(el);
    setTimeout(() => el.remove(), undo ? 8000 : 4200);
  }
  function bump(selector, by) {
    document.querySelectorAll(selector).forEach((badge) => {
      const n = parseInt(badge.textContent, 10);
      if (Number.isNaN(n)) return;
      const next = Math.max(0, n + by);
      badge.textContent = String(next);
      if (badge.classList.contains("alert")) badge.hidden = next === 0;
    });
  }
  async function post(action, form) {
    const body = new URLSearchParams(new FormData(form));
    const response = await fetch(action, { method: "POST", body, credentials: "same-origin" });
    return response.ok && !new URL(response.url).searchParams.has("error");
  }
  document.addEventListener("submit", async (event) => {
    const form = event.target;
    const button = form.querySelector(":scope > button.check");
    if (!button || event.defaultPrevented) return;
    event.preventDefault();
    button.disabled = true;
    const row = form.closest(".item, .tl-row, tr, li") || form.parentElement;
    const isTask = !!form.querySelector("[name=next_state]");
    const name = (button.getAttribute("aria-label") || "").replace(/^Mark (done|complete): /, "");
    let ok = false;
    try { ok = await post(form.action, form); } catch (_) { ok = false; }
    if (!ok) {
      button.disabled = false;
      toast("That couldn’t be checked off. Try again.");
      return;
    }
    const overdue = !!row?.querySelector(".due.overdue, .tl-due.overdue");
    const dues = [...(row?.querySelectorAll(".due") || [])].map((due) => [due, due.className, due.textContent]);
    const doneClass = row?.tagName === "TR" ? "is-done" : "done";
    row?.classList.add(doneClass);
    const mark = document.createElement("span");
    mark.className = "check on";
    mark.setAttribute("aria-hidden", "true");
    form.replaceWith(mark);
    dues.forEach(([due]) => { due.className = "due later"; due.textContent = "Done"; });
    const counts = isTask
      ? ['.nav a[href^="/app/tasks"] .count', 'nav.tabs a[href$="/tasks"] .n']
      : [...(overdue ? ['.nav a[href^="/app/deadlines"] .count'] : []), 'nav.tabs a[href$="/deadlines"] .n'];
    // The Deadlines page's tabs: the row leaves each open tab it counted toward and joins Completed.
    (row?.dataset.tabs || "").split(" ").filter(Boolean).forEach((tab) => counts.push('[data-dl-count="' + tab + '"]'));
    counts.forEach((selector) => bump(selector, -1));
    if (row?.dataset.tabs !== undefined) bump('[data-dl-count="complete"]', 1);
    // Undo, within the few minutes Navigator allows: put the row back exactly as it was, still on this page.
    const undoAction = isTask
      ? form.action.replace(/\/transition$/, "/undo")
      : form.action.replace(/\/complete$/, "/undo");
    const undo = async () => {
      let undone = false;
      try { undone = await post(undoAction, form); } catch (_) { undone = false; }
      if (!undone) { toast("That can’t be undone any more."); return; }
      mark.replaceWith(form);
      button.disabled = false;
      row?.classList.remove(doneClass);
      dues.forEach(([due, className, text]) => { due.className = className; due.textContent = text; });
      counts.forEach((selector) => bump(selector, 1));
      if (row?.dataset.tabs !== undefined) bump('[data-dl-count="complete"]', -1);
      toast(name ? "Reopened · " + name : "Reopened");
    };
    if (isTask) toast(name ? "Task done · " + name : "Task done", undo);
    else toast(name ? "Completed · " + name : "Completed", undo);
  });
  // The Matters page's star: the viewer's own bookmark, toggled in place.
  document.addEventListener("submit", async (event) => {
    const form = event.target.closest("form[data-star]");
    if (!form || event.defaultPrevented) return;
    event.preventDefault();
    const button = form.querySelector("button.star");
    const on = form.querySelector("[name=on]");
    const starring = on.value === "1";
    let ok = false;
    try { ok = await post(form.action, form); } catch (_) { ok = false; }
    if (!ok) { toast("That star couldn’t be saved. Try again."); return; }
    button.classList.toggle("on", starring);
    button.setAttribute("aria-pressed", String(starring));
    const name = (button.getAttribute("aria-label") || "").replace(/^(Unstar|Star) /, "");
    button.setAttribute("aria-label", (starring ? "Unstar " : "Star ") + name);
    on.value = starring ? "0" : "1";
  });
  // How much of the viewport's top a banner above the shell still covers, for the sidebar's height.
  let placing = false;
  function placeSidebar() {
    placing = false;
    const el = shell();
    if (el) document.documentElement.style.setProperty("--shell-top", Math.max(0, el.getBoundingClientRect().top) + "px");
  }
  const schedulePlace = () => { if (!placing) { placing = true; requestAnimationFrame(placeSidebar); } };
  addEventListener("scroll", schedulePlace, { passive: true });
  addEventListener("resize", schedulePlace);
  function initializeSidebar() {
    placeSidebar();
    restoreSidebarMode();
  }
  desktop.addEventListener("change", () => sidebarMode(shell()?.classList.contains("nav-compact") ?? false));
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", initializeSidebar);
  else initializeSidebar();
  // Escape closes a menu or the drawer and hands focus back to whatever opened it.
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    const back = opener;
    closeAll();
    opener = null;
    back?.focus();
  });
  addEventListener("resize", () => { if (pop) closeAll(); });

  // The week grid's red line marks the viewer's own time of day, as the prototype's does.
  document.querySelectorAll(".week .col[data-today]").forEach((col) => {
    const first = Number(col.dataset.firstHour);
    const px = Number(col.dataset.hourPx);
    const now = new Date();
    const at = now.getHours() - first + now.getMinutes() / 60;
    if (at < 0 || at * px >= col.offsetHeight) return;
    const line = document.createElement("div");
    line.className = "now-line";
    line.style.top = at * px + "px";
    col.prepend(line);
  });
  // The case timeline opens at its Today divider, unless the address already points somewhere on the page.
  if (!location.hash) document.querySelector("[data-open-at='today'] #today")?.scrollIntoView({ block: "start" });
  // The greeting follows the viewer's own time of day, as the prototype's does.
  const h1 = document.querySelector("h1[data-greet-name]");
  if (h1) {
    const hour = new Date().getHours();
    const part = hour < 12 ? "Good morning" : hour < 17 ? "Good afternoon" : "Good evening";
    const name = h1.dataset.greetName;
    h1.textContent = name ? part + ", " + name : part;
  }
  // Instants arrive labelled in UTC; show each in the reader's own time zone. `dateStyle`/`timeStyle` cannot be
  // combined with `timeZoneName` (the browser throws "Invalid option"), so the fields are named one by one. A
  // relabel that still fails leaves the UTC label and never stops the rest of this script, the drawer included.
  try {
    const local = new Intl.DateTimeFormat(undefined, {
      year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short",
    });
    document.querySelectorAll("time[data-local]").forEach((t) => {
      const at = new Date(t.getAttribute("datetime"));
      if (!Number.isNaN(at.getTime())) t.textContent = local.format(at);
    });
  } catch (_) { /* keep the server's UTC labels */ }

  // The deadline and task drawer (Waleed, 2026-12-05). A deadline or task clicked on Home, Calendar, Deadlines, Tasks or
  // a matter's tabs opens over the page, with its own ?item= address: Back closes it and a link opens it. The drawer is
  // served whole by /app/items/{deadline|task}/{id}; its forms post and the page reloads with the saved item, so every
  // count and list stays right. Without this script the same rows open the item on its matter.
  const ITEM = /^(deadline|task)[:-]([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;
  let drawerOpener = null;
  function itemKeyOf(target) {
    // A link or row whose address names the item: /app/projects/{code}/deadlines#deadline-{id}.
    const linked = target.closest("a[href*='#deadline-'], a[href*='#task-'], [data-href*='#deadline-'], [data-href*='#task-']");
    if (linked) {
      const raw = linked.getAttribute("href") || linked.dataset.href || "";
      const m = ITEM.exec(raw.split("#")[1] || "");
      if (m) return m[1].toLowerCase() + ":" + m[2].toLowerCase();
    }
    // A row on a matter's Deadlines or Tasks tab, named by its id.
    const row = target.closest(".tl-row[id], .item[id], tr[id], li[id], .project-deadlines__row[id]");
    if (row && !target.closest("#item-drawer")) {
      const m = ITEM.exec(row.id);
      if (m) return m[1].toLowerCase() + ":" + m[2].toLowerCase();
    }
    return null;
  }
  function drawerHost() {
    let host = document.getElementById("item-drawer-host");
    if (!host) {
      host = document.createElement("div");
      host.id = "item-drawer-host";
      document.body.appendChild(host);
    }
    return host;
  }
  function withItem(key) {
    const url = new URL(location.href);
    url.searchParams.delete("open");
    if (key) url.searchParams.set("item", key); else url.searchParams.delete("item");
    return url.pathname + url.search + url.hash;
  }
  async function openDrawer(key, push) {
    const m = ITEM.exec(key || "");
    if (!m) return;
    if (await showDrawer("/app/items/" + m[1] + "/" + m[2]) && push) history.pushState({ drawer: key }, "", withItem(key));
  }
  // Fetch a drawer and show it over the page; false when it could not be opened.
  async function showDrawer(address, quiet) {
    let html = "";
    try {
      const response = await fetch(address, { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (!response.ok && quiet) return false;
      if (!response.ok) { toast(response.status === 404 ? "That item isn’t available." : "That item couldn’t be opened."); return false; }
      html = await response.text();
    } catch (_) { toast("That item couldn’t be opened."); return false; }
    const host = drawerHost();
    host.innerHTML = '<div class="item-drawer-scrim" data-drawer-close="true"></div>' + html;
    document.body.classList.add("drawer-open");
    (host.querySelector("[autofocus]") || host.querySelector("[data-drawer-close].x"))?.focus();
    syncAllDay(host);
    syncNewKind(host);
    return true;
  }
  // A document, contact, notation or court date has a page of its own: the modal shows that page's content, under the
  // same access rules, with its address in ?open=. An item with neither page nor drawer carries its facts on its row
  // (item_drawer::facts). A matter and the sections are places, so they still open as pages.
  const UUID = "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
  const RECORD = new RegExp("^/app/(contacts/" + UUID + "|hearings/" + UUID + "|forms/view/[\\w.~%-]+|projects/[\\w-]+/documents/" + UUID + ")$", "i");
  // What a click opens: a record's address or a row's facts. A link or control inside a row keeps its own job.
  function cardOf(target) {
    const row = target.closest("a[href], [data-href], [data-facts]");
    const control = target.closest("button, form, input, select, textarea, summary, label");
    if (!row || (control && row.contains(control)) || row.matches("[download], [target=_blank]")) return null;
    const address = row.getAttribute("href") || row.dataset.href || "";
    if (RECORD.test(address)) return { record: address };
    const holder = row.closest("[data-facts]");
    if (holder && (holder === row || address === holder.dataset.href)) return { facts: holder };
    return null;
  }
  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text) node.textContent = text;
    return node;
  }
  function showCard(tag, wide, title, body) {
    const host = drawerHost();
    const scrim = el("div", "item-drawer-scrim");
    scrim.dataset.drawerClose = "true";
    const drawer = el("aside", wide ? "item-drawer item-drawer--record" : "item-drawer");
    drawer.classList.add("item-drawer--modal");
    drawer.id = "item-drawer";
    drawer.setAttribute("role", "dialog");
    drawer.setAttribute("aria-modal", "true");
    drawer.setAttribute("aria-label", title);
    const head = el("header", "item-drawer__head");
    if (tag) head.append(el("span", "tag grey", tag));
    const close = el("button", "nav-btn x", "×");
    close.type = "button";
    close.dataset.drawerClose = "true";
    close.setAttribute("aria-label", "Close");
    head.append(close);
    body.classList.add("item-drawer__body");
    drawer.append(head, body);
    host.replaceChildren(scrim, drawer);
    document.body.classList.add("drawer-open");
    close.focus();
  }
  function openLink(address, text) {
    const actions = el("div", "item-drawer__actions");
    const link = el("a", "nav-btn", text);
    link.href = address;
    link.dataset.fullPage = "true";
    if (link.origin !== location.origin) {
      link.target = "_blank";
      link.rel = "noopener noreferrer";
    }
    actions.append(link);
    return actions;
  }
  function showFacts(row) {
    let facts;
    try { facts = JSON.parse(row.dataset.facts); } catch (_) { return; }
    const body = el("div");
    const list = el("dl", "facts");
    facts.rows.forEach(([label, value]) => list.append(el("dt", "", label), el("dd", "", value)));
    body.append(el("h2", "", facts.title), list);
    const address = row.getAttribute("href") || row.dataset.href;
    if (address && facts.open) body.append(openLink(address, facts.open));
    showCard(facts.tag, false, facts.title, body);
  }
  async function openRecord(requested, push) {
    // Built on a fixed start, so an address from ?open= can only name one of this site's own records.
    const record = RECORD.exec(requested || "");
    if (!record) return;
    const address = "/app/" + record[1];
    // A court date is a calendar event: its drawer shows the event, with a link to its own page. A client has no event
    // drawer, so theirs shows the page.
    const court = new RegExp("^/app/hearings/(" + UUID + ")$", "i").exec(address);
    if (court && await showDrawer("/app/items/deadline/" + court[1], true)) {
      const key = "deadline:" + court[1].toLowerCase();
      history[push ? "pushState" : "replaceState"](push ? { drawer: key } : history.state, "", withItem(key));
      return;
    }
    let page = null;
    try {
      const response = await fetch(address, { credentials: "same-origin", headers: { Accept: "text/html" } });
      if (response.ok && !response.redirected) page = new DOMParser().parseFromString(await response.text(), "text/html");
    } catch (_) { page = null; }
    const main = page?.querySelector("main");
    if (!main) { toast("That item couldn’t be opened."); return; }
    main.querySelectorAll("script, style, link").forEach((node) => node.remove());
    main.querySelectorAll("#workspace-main").forEach((node) => node.removeAttribute("id"));
    const body = el("div", main.id === "workspace-main" ? "" : main.className);
    body.append(openLink(address, "Open full page"), ...main.childNodes);
    showCard("", true, main.querySelector("h1")?.textContent || body.querySelector("h1")?.textContent || "Item", body);
    if (body.querySelector(".pdf-viewer")) {
      if (window.__navPdfViewer) document.dispatchEvent(new Event("navigator:drawer"));
      else document.head.append(Object.assign(el("script"), { src: "/public/js/pdf-viewer.js" }));
    }
    // A record opened from another drawer takes its place, so closing it returns to the page underneath.
    if (push) history.pushState({ drawer: address }, "", withOpen(address));
    else history.replaceState(history.state, "", withOpen(address));
  }
  function withOpen(address) {
    const url = new URL(withItem(null), location.href);
    url.searchParams.set("open", address);
    return url.pathname + url.search + url.hash;
  }
  // The new-item drawer shows the date-and-kind fields only for a deadline; a task is all day.
  function syncNewKind(root) {
    const form = root.matches?.("form[data-drawer-create]") ? root : root.querySelector("form[data-drawer-create]");
    if (!form) return;
    const task = form.querySelector("[data-new-kind][value=task]")?.checked;
    form.querySelectorAll("[data-deadline-only]").forEach((el) => {
      el.hidden = !!task;
      el.querySelectorAll("input, select").forEach((field) => (field.disabled = !!task));
    });
    if (!task) syncAllDay(form);
  }
  function closeDrawer(fromHistory) {
    const host = document.getElementById("item-drawer-host");
    if (!host || !host.firstChild) return;
    host.innerHTML = "";
    document.body.classList.remove("drawer-open");
    if (!fromHistory) {
      if (history.state && history.state.drawer) history.back();
      else history.replaceState(null, "", withItem(null));
    }
    drawerOpener?.focus?.();
    drawerOpener = null;
  }
  function syncAllDay(root) {
    root.querySelectorAll("[data-all-day]").forEach((box) => {
      const time = box.form?.querySelector("[data-all-day-time]");
      if (time) time.disabled = box.checked;
    });
  }
  document.addEventListener("click", (event) => {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const inDrawer = event.target.closest("#item-drawer-host");
    if (inDrawer) {
      if (event.target.closest("[data-drawer-close]")) { event.preventDefault(); closeDrawer(false); return; }
      const ask = event.target.closest("[data-drawer-confirm]");
      if (ask) { ask.hidden = true; ask.parentElement.querySelector(".item-drawer__confirm").hidden = false; return; }
      const keep = event.target.closest("[data-drawer-keep]");
      if (keep) { const box = keep.closest(".item-drawer__confirm"); box.hidden = true; box.parentElement.querySelector("[data-drawer-confirm]").hidden = false; }
      // A record named in the drawer (a court date's page, a shared document) replaces what it shows.
      const inner = event.target.closest("[data-full-page]") ? null : cardOf(event.target);
      if (inner?.record) { event.preventDefault(); openRecord(inner.record, false); return; }
      const earlier = event.target.closest("a[href]") && itemKeyOf(event.target);
      if (earlier) { event.preventDefault(); history.replaceState(history.state, "", withItem(earlier)); openDrawer(earlier, false); }
      return;
    }
    const card = itemKeyOf(event.target) ? null : cardOf(event.target);
    if (card) {
      event.preventDefault();
      event.stopImmediatePropagation();
      drawerOpener = event.target.closest("a, [data-href], [data-facts]");
      if (card.record) openRecord(card.record, true); else showFacts(card.facts);
      return;
    }
    // A check circle, a form, or any control other than the item's own link keeps its own job.
    const control = event.target.closest("button, form, input, select, textarea, details, summary, label");
    if (control) return;
    const key = itemKeyOf(event.target);
    if (!key) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    drawerOpener = event.target.closest("a, [data-href], [id]");
    openDrawer(key, true);
  }, true);
  document.addEventListener("change", (event) => {
    if (event.target.matches?.("#item-drawer [data-all-day]")) syncAllDay(event.target.form);
    if (event.target.matches?.("#item-drawer [data-new-kind]")) syncNewKind(event.target.form);
  });
  document.addEventListener("keydown", (event) => {
    if ((event.key === "Enter" || event.key === " ") && event.target.matches?.("[data-facts][role=button]")) {
      event.preventDefault();
      drawerOpener = event.target;
      showFacts(event.target);
    }
  });
  document.addEventListener("submit", async (event) => {
    // A record's own form (a court date's objectives, coverage or report) saves in place too, unless it sends a file.
    const form = event.target.closest("#item-drawer form[data-drawer-action], #item-drawer.item-drawer--record form[method=post]:not([enctype='multipart/form-data'])");
    if (!form) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    form.querySelectorAll("button[type=submit]").forEach((b) => (b.disabled = true));
    let ok = false;
    let landed = null;
    let reason = "That couldn’t be saved. Try again.";
    try {
      const response = await fetch(form.getAttribute("action"), { method: "POST", body: new URLSearchParams(new FormData(form, event.submitter)), credentials: "same-origin" });
      ok = response.ok && !new URL(response.url).searchParams.has("error");
      landed = response.url;
      if (!ok) reason = (await response.json().catch(() => null))?.message || reason;
    } catch (_) { ok = false; }
    if (!ok) {
      form.querySelectorAll("button[type=submit]").forEach((b) => (b.disabled = false));
      toast(reason);
      return;
    }
    // A deleted item leaves the page; a new one opens in its drawer; anything else reopens saved, with the lists and
    // counts brought up to date.
    if (form.hasAttribute("data-drawer-delete")) location.replace(withItem(null));
    else if (form.hasAttribute("data-drawer-create") && landed) location.replace(landed);
    else location.reload();
  }, true);
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && document.getElementById("item-drawer")) { event.preventDefault(); closeDrawer(false); }
  });
  function openAddressed() {
    const query = new URL(location.href).searchParams;
    if (query.get("item")) openDrawer(query.get("item"), false);
    else if (query.get("open")) openRecord(query.get("open"), false);
    else return false;
    return true;
  }
  window.addEventListener("popstate", () => { if (!openAddressed()) closeDrawer(true); });
  openAddressed();

  // The Calendar works like a small Google Calendar (Waleed, 2026-12-05). Drag a deadline or task to another day, or to
  // a time on the week or day grid; drop it on the all-day row to make it all day; drag an appearance's bottom edge to
  // change its length; click an empty slot to create something there. Each change posts at once to
  // /app/items/{kind}/{id}/move and the page reloads with it saved. A touch screen scrolls instead of dragging; tapping
  // an item still opens it. Without this script the calendar is still a full set of links.
  const card = document.querySelector("[data-calendar]");
  if (card) {
    const csrf = card.dataset.csrf || "";
    const firstHour = Number(card.dataset.firstHour) || 7;
    const hourPx = Number(card.dataset.hourPx) || 52;
    const SNAP = 15;
    const toMinutes = (t) => { const [h, m] = (t || "").split(":").map(Number); return Number.isFinite(h) ? h * 60 + (m || 0) : null; };
    const hhmm = (m) => String(Math.floor(m / 60)).padStart(2, "0") + ":" + String(m % 60).padStart(2, "0");
    const label = (m) => { const h = Math.floor(m / 60), mm = m % 60; return (h % 12 || 12) + (mm ? ":" + String(mm).padStart(2, "0") : "") + (h < 12 ? " AM" : " PM"); };
    const minutesAt = (col, y) => {
      const raw = (y - col.getBoundingClientRect().top) / hourPx * 60 + firstHour * 60;
      return Math.max(0, Math.min(Math.round(raw / SNAP) * SNAP, 24 * 60 - SNAP));
    };
    const slotAt = (x, y) => document.elementFromPoint(x, y)?.closest("[data-calendar] .col[data-day], [data-calendar] .allday[data-day], [data-calendar] .cell[data-day]");
    const dayLabel = (iso) => new Date(iso + "T12:00:00").toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" });
    let drag = null;
    let swallowClick = false;
    let hint = null;
    function showHint(text, x, y) {
      if (!hint) { hint = document.createElement("div"); hint.className = "cal-drag-hint"; document.body.appendChild(hint); }
      hint.textContent = text;
      hint.style.left = x + 14 + "px";
      hint.style.top = y + 14 + "px";
    }
    function mark(slot) {
      card.querySelectorAll(".drop-target").forEach((el) => el !== slot && el.classList.remove("drop-target"));
      slot?.classList.add("drop-target");
    }
    function endDrag() {
      drag?.ev.classList.remove("dragging");
      document.body.classList.remove("cal-dragging");
      mark(null);
      hint?.remove();
      hint = null;
      drag = null;
    }
    async function post(item, fields) {
      const [kind, id] = item.split(":");
      const body = new URLSearchParams({ _csrf: csrf, ...fields });
      try {
        const response = await fetch("/app/items/" + kind + "/" + id + "/move", { method: "POST", body, credentials: "same-origin" });
        if (response.ok) { location.reload(); return; }
        toast((await response.json().catch(() => null))?.message || "That couldn’t be moved. Try again.");
      } catch (_) { toast("That couldn’t be moved. Try again."); }
      location.reload();
    }
    card.addEventListener("dragstart", (event) => { if (event.target.closest?.("[data-move]")) event.preventDefault(); });
    card.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || event.pointerType === "touch") return;
      const ev = event.target.closest("[data-move]");
      if (!ev) return;
      // Keep the browser from starting its own link drag, which would cancel this one.
      event.preventDefault();
      const rect = ev.getBoundingClientRect();
      drag = {
        ev, x: event.clientX, y: event.clientY, moved: false,
        resize: !!event.target.closest("[data-resize]"),
        start: toMinutes(ev.dataset.time),
        grab: ev.closest(".col") ? event.clientY - rect.top : 0,
        needsTime: ev.dataset.needsTime === "true",
      };
    });
    document.addEventListener("pointermove", (event) => {
      if (!drag) return;
      if (!drag.moved && Math.hypot(event.clientX - drag.x, event.clientY - drag.y) < 5) return;
      if (!drag.moved) { drag.moved = true; drag.ev.classList.add("dragging"); document.body.classList.add("cal-dragging"); }
      event.preventDefault();
      if (drag.resize) {
        const col = drag.ev.closest(".col");
        const length = Math.max(SNAP, minutesAt(col, event.clientY) - drag.start);
        drag.minutes = length;
        drag.ev.style.height = Math.max(24, length * hourPx / 60 - 3) + "px";
        showHint(label(drag.start) + " – " + label(drag.start + length), event.clientX, event.clientY);
        return;
      }
      const slot = slotAt(event.clientX, event.clientY);
      mark(slot);
      drag.slot = slot;
      if (!slot) { showHint("Drop on a day", event.clientX, event.clientY); return; }
      if (slot.classList.contains("col") && !drag.needsTime) {
        // A deadline is all day on Google Calendar; a drop on the grid moves its day and keeps its cutoff.
        drag.time = null;
        showHint(dayLabel(slot.dataset.day), event.clientX, event.clientY);
      } else if (slot.classList.contains("col")) {
        drag.time = hhmm(minutesAt(slot, event.clientY - drag.grab));
        showHint(dayLabel(slot.dataset.day) + " · " + label(toMinutes(drag.time)), event.clientX, event.clientY);
      } else if (slot.classList.contains("allday")) {
        drag.time = "";
        showHint(drag.needsTime ? "A hearing needs a time" : dayLabel(slot.dataset.day) + " · All day", event.clientX, event.clientY);
      } else {
        // A month cell keeps the item's own time.
        drag.time = drag.ev.dataset.time || null;
        showHint(dayLabel(slot.dataset.day), event.clientX, event.clientY);
      }
    });
    document.addEventListener("pointerup", () => {
      if (!drag) return;
      const done = drag;
      endDrag();
      if (!done.moved) return;
      swallowClick = true;
      setTimeout(() => (swallowClick = false), 0);
      const item = done.ev.dataset.move;
      if (done.resize) {
        if (done.minutes) post(item, { date: done.ev.closest(".col").dataset.day, time: hhmm(done.start), minutes: String(done.minutes) });
        return;
      }
      if (!done.slot) return;
      if (done.time === "" && done.needsTime) { toast("A hearing or other appearance needs a time."); return; }
      // A month drop keeps the item as it was: its time if it has one, otherwise all day.
      const fields = { date: done.slot.dataset.day };
      if (done.time) fields.time = done.time;
      post(item, fields);
    });
    document.addEventListener("pointercancel", () => { if (drag) { const moved = drag.moved; endDrag(); if (moved) location.reload(); } });
    document.addEventListener("keydown", (event) => { if (event.key === "Escape" && drag) { endDrag(); location.reload(); } });
    // A drag ends without opening the item; a click on an empty slot opens a new one there.
    window.addEventListener("click", (event) => {
      if (swallowClick) { event.preventDefault(); event.stopImmediatePropagation(); return; }
      if (event.button !== 0 || event.target.closest("a, button, form, input, select, label, #item-drawer-host")) return;
      const slot = event.target.closest("[data-calendar] .col[data-day], [data-calendar] .allday[data-day], [data-calendar] .cell[data-day]");
      if (!slot) return;
      event.preventDefault();
      const query = new URLSearchParams({ date: slot.dataset.day });
      if (slot.classList.contains("col")) query.set("time", hhmm(minutesAt(slot, event.clientY)));
      if (card.dataset.matter) query.set("matter", card.dataset.matter);
      drawerOpener = slot;
      showDrawer("/app/items/new?" + query);
    }, true);
  }
})();
