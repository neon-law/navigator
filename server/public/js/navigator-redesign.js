// The redesigned shell's menus (the prototype's popovers), its phone drawer, and the home greeting.
// First-party and same-origin. Every menu item is a plain link, so the page still works without this script.
(() => {
  "use strict";
  let pop = null;
  let opener = null;
  const overlay = () => document.getElementById("overlay");
  const shell = () => document.getElementById("shell");

  function closeAll() {
    if (pop) { pop.remove(); pop = null; }
    shell()?.classList.remove("nav-open");
    const o = overlay();
    if (o) o.hidden = true;
    document.querySelectorAll("[data-pop][aria-expanded=true]").forEach((b) => b.setAttribute("aria-expanded", "false"));
  }

  // Same placement as the prototype's popover(): under the anchor, kept on screen.
  function open(anchor, template) {
    closeAll();
    pop = document.createElement("div");
    pop.className = "popover";
    pop.setAttribute("role", "menu");
    // A <template> holds a menu's links, or a hidden element does where the links must be on the page anyway.
    if (template.content) pop.appendChild(template.content.cloneNode(true));
    else template.querySelectorAll(":scope > *").forEach((node) => pop.appendChild(node.cloneNode(true)));
    document.body.appendChild(pop);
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
      const template = document.getElementById(trigger.dataset.pop);
      if (template) {
        event.preventDefault();
        if (pop && trigger.getAttribute("aria-expanded") === "true") closeAll();
        else open(trigger, template);
        return;
      }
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
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", placeSidebar);
  else placeSidebar();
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
})();
