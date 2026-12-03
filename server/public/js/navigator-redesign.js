// The redesigned shell's menus (the prototype's popovers), its phone drawer, and the home greeting.
// First-party and same-origin. Every menu item is a plain link, so the page still works without this script.
(() => {
  "use strict";
  let pop = null;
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
    pop.appendChild(template.content.cloneNode(true));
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
    if (event.target.closest("[data-act=nav-open]")) {
      event.preventDefault();
      closeAll();
      shell()?.classList.add("nav-open");
      const o = overlay();
      if (o) o.hidden = false;
      return;
    }
    if (pop && !event.target.closest(".popover")) closeAll();
    if (event.target === overlay()) closeAll();
    // An agenda row opens its item, except where the click lands on its check circle or a link.
    const item = event.target.closest(".item[data-href]");
    if (item && !event.target.closest("a, button, form")) window.location.href = item.dataset.href;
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
  document.addEventListener("keydown", (event) => { if (event.key === "Escape") closeAll(); });
  addEventListener("resize", () => { if (pop) closeAll(); });

  // The greeting follows the viewer's own time of day, as the prototype's does.
  const h1 = document.querySelector("h1[data-greet-name]");
  if (h1) {
    const hour = new Date().getHours();
    const part = hour < 12 ? "Good morning" : hour < 17 ? "Good afternoon" : "Good evening";
    const name = h1.dataset.greetName;
    h1.textContent = name ? part + ", " + name : part;
  }
})();
