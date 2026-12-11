// Billing in the redesign (the billing prototype's dashboard behavior). First-party and same-origin.
// Every form is a plain POST, so time still saves without this script; it adds the drawers and shortcuts.
(() => {
  "use strict";
  // A form that ends something for the lawyer (deleting an expense) asks once; its own words are the question.
  // A button with a busy label (sending an invoice to Stripe) shows it and takes no second click while it works.
  document.addEventListener("submit", (event) => {
    const form = event.target instanceof HTMLFormElement ? event.target : undefined;
    const ask = form?.dataset.confirm;
    if (ask && !window.confirm(ask)) event.preventDefault();
    if (event.defaultPrevented || !form) return;
    const button = form.querySelector("button[data-busy-label]");
    if (!button) return;
    button.textContent = button.dataset.busyLabel;
    button.disabled = true;
    button.setAttribute("aria-busy", "true");
  });
  const app = document.querySelector(".billing-app");
  if (!app) return;
  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const overlay = () => document.getElementById("overlay");
  const MODE_KEY = "navigator.billing.entry-mode";
  const ROWS_KEY = "navigator.billing.bulk-rows";
  const read = (k) => { try { return localStorage.getItem(k); } catch { return null; } };
  const write = (k, v) => { try { localStorage.setItem(k, v); } catch { /* optional */ } };

  // The prototype's parseHours: 1.2, 1:15, 1h 15m or 75m; partial tenths round up.
  function tenths(raw) {
    const t = String(raw || "").trim();
    let m, minutes;
    if ((m = /^(\d+):(\d{2})$/.exec(t)) && +m[2] < 60) minutes = +m[1] * 60 + +m[2];
    else if ((m = /^(\d+)h(?:\s*(\d+)m)?$/.exec(t))) minutes = +m[1] * 60 + +(m[2] || 0);
    else if ((m = /^(\d+)m$/.exec(t))) minutes = +m[1];
    else if ((m = /^(\d*)(?:\.(\d*))?$/.exec(t)) && t) {
      const f = m[2] || "";
      minutes = +(m[1] || 0) * 60 + (+(f.charAt(0) || 0) + (/[1-9]/.test(f.slice(1)) ? 1 : 0)) * 6;
    }
    // 0 hours records no-charge work; the server refuses it for billable time.
    return minutes >= 0 && minutes <= 1440 ? Math.ceil(minutes / 6) : null;
  }
  const H = (t) => (t / 10).toFixed(1);
  // The prototype's money(): whole dollars, or dollars and cents.
  const money = (c, cents) => (c < 0 ? "−" : "") + "$" + (Math.abs(c) / 100).toLocaleString("en-US",
    { minimumFractionDigits: cents ? 2 : 0, maximumFractionDigits: cents ? 2 : 0 });
  const rateOf = (select) => +(select?.selectedOptions[0]?.dataset.rate || 0);

  function closeDrawers() {
    $$(".billing-app .drawer").forEach((d) => (d.hidden = true));
    const o = overlay();
    if (o) o.hidden = true;
  }
  function openDrawer(mode) {
    closeDrawers();
    const d = document.getElementById(mode === "multi" ? "entry-multi" : "entry-single");
    if (!d) return;
    d.hidden = false;
    const o = overlay();
    if (o) o.hidden = false;
    write(MODE_KEY, mode);
    setTimeout(() => $("select, input:not([type=hidden])", d)?.focus(), 30);
  }
  // The server draws "today" in UTC; in the evening that is already tomorrow in the United States. New entries and
  // expenses open on the lawyer's own date instead.
  (() => {
    const now = new Date();
    const local = [now.getFullYear(), String(now.getMonth() + 1).padStart(2, "0"), String(now.getDate()).padStart(2, "0")].join("-");
    $$('.billing-app input[type="date"][max]').forEach((f) => {
      if (f.max > local) {
        if (f.value === f.max) f.value = local;
        f.max = local;
      }
    });
  })();

  // New expense: one drawer, on Billing › Expenses and on a matter's Billing tab.
  function openExpense() {
    const d = document.getElementById("expense-new");
    if (!d) return;
    closeDrawers();
    d.hidden = false;
    const o = overlay();
    if (o) o.hidden = false;
    setTimeout(() => $("select:not([disabled]), input:not([type=hidden])", d)?.focus(), 30);
  }
  // "Record expense" on a receipt in Costs lands here with the drawer filled from it: open it at once.
  if (document.querySelector("#expense-new[data-open]")) setTimeout(openExpense, 0);
  function openEdit(d) {
    const drawer = document.getElementById("entry-edit");
    const form = document.getElementById("edit-form");
    if (!drawer || !form) return;
    closeDrawers();
    form.action = "/app/portal/time-entries/" + encodeURIComponent(d.editId);
    const del = document.getElementById("e-delete");
    if (del) del.formAction = "/app/portal/time-entries/" + encodeURIComponent(d.editId) + "/delete";
    $("#e-day", form).value = d.editDay || "";
    $("#e-hours", form).value = d.editHours || "";
    $("#e-desc", form).value = d.editDesc || "";
    $("#e-act", form).value = d.editAct || "";
    $("#e-bill", form).checked = d.editBillable === "true";
    $("#e-matter", drawer).textContent = d.editMatter || "";
    drawer.hidden = false;
    const o = overlay();
    if (o) o.hidden = false;
    setTimeout(() => $("#e-hours", form)?.focus(), 30);
  }
  // Deleting is final for the lawyer (the history keeps it), so it asks once.
  document.getElementById("e-delete")?.addEventListener("click", (event) => {
    if (!window.confirm("Delete this time entry? It leaves every list and can't go on an invoice.")) event.preventDefault();
  });
  const preferred = () => (read(MODE_KEY) === "multi" ? "multi" : "single");

  // Work dates follow the lawyer's own calendar day, not the server's UTC date: an evening in Chicago is still
  // the same day there. The server marks its date on the billing area; date fields set to it move to the local day.
  const ymd = (d) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
  const localToday = ymd(new Date());
  const serverToday = app.dataset.today;
  // Day labels ("Today", "Yesterday", "Mon, Nov 30"), by the same local calendar.
  const localYesterday = (() => { const d = new Date(); d.setDate(d.getDate() - 1); return ymd(d); })();
  const DOW = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
  const MON = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  const dateOf = (s) => { const [y, m, d] = s.split("-").map(Number); return new Date(y, m - 1, d); };
  const near = (s) => s === localToday || s === localYesterday;
  $$("[data-day]", app).forEach((el) => {
    const s = el.dataset.day, d = dateOf(s);
    el.textContent = s === localToday ? "Today" : s === localYesterday ? "Yesterday" : `${DOW[d.getDay()]}, ${MON[d.getMonth()]} ${d.getDate()}`;
  });
  $$("[data-day-short]", app).forEach((el) => {
    const s = el.dataset.dayShort, d = dateOf(s);
    el.textContent = near(s) ? `${MON[d.getMonth()]} ${d.getDate()}` : "";
  });
  if (serverToday && serverToday !== localToday) {
    $$("input[type=date]", app).forEach((input) => {
      if (input.max === serverToday) input.max = localToday;
      if (input.value === serverToday) input.value = localToday;
    });
    const yesterday = new Date();
    yesterday.setDate(yesterday.getDate() - 1);
    const [today, before] = $$("#quick-date button");
    if (today) today.dataset.d = localToday;
    if (before) before.dataset.d = ymd(yesterday);
    const quickDay = document.getElementById("quick-day");
    if (quickDay && quickDay.value === serverToday) quickDay.value = localToday;
  }

  // Rows: 5 or 10 shown; "Add row" reveals the next hidden row, then clones.
  const bulk = document.getElementById("entry-multi");
  const rows = () => $$(".bulk-row", bulk);
  const filled = (r) => $$("select, input[name=activity], textarea, input[name=hours]", r).some((f) => f.value.trim());
  function recalc() {
    if (!bulk) return;
    let t = 0, n = 0;
    const visible = rows().filter((r) => !r.hidden);
    let amt = 0;
    visible.forEach((r) => {
      const h = tenths($("[name=hours]", r).value);
      const bill = $("input[type=checkbox][name=billable]", r)?.checked;
      // A principal's rate typed on the row comes before the matter's rate.
      const own = $("[name=rate]", r), typed = own && own.value.trim() !== "" ? Math.round(parseFloat(own.value) * 100) : NaN;
      const rate = Number.isFinite(typed) && typed >= 0 ? typed : rateOf($("select", r));
      const a = h && bill ? Math.round((h * rate) / 10) : 0;
      const cell = $("[data-amt]", r);
      if (cell) cell.textContent = h ? (bill ? (rate ? money(a, true) : "No rate") : "No charge") : "";
      if (h) { t += h; amt += a; }
      if (filled(r)) n++;
    });
    $("#bulk-total", bulk).innerHTML = `<b>${H(t)} h</b> · ${money(amt, true)} · ${n} of ${visible.length} rows filled`;
    $("#bulk-save", bulk).textContent = n ? `Save ${n} entr${n === 1 ? "y" : "ies"}` : "Save all";
  }
  function showRows(n) {
    rows().forEach((r, i) => { r.hidden = i >= n && !filled(r); });
    $$("[data-bulk-rows]", bulk).forEach((b) => b.classList.toggle("on", +b.dataset.bulkRows === n));
    write(ROWS_KEY, String(n));
    recalc();
  }
  function addRow() {
    const next = rows().find((r) => r.hidden);
    if (next) { next.hidden = false; recalc(); return next; }
    const last = rows().at(-1);
    const row = last.cloneNode(true);
    const n = rows().length + 1;
    row.dataset.i = String(n - 1);
    row.dataset.dateSet = "";
    $(".bulk-n", row).textContent = String(n);
    $$("input, select, textarea", row).forEach((f) => {
      if (f.name === "request_id") f.value = crypto.randomUUID();
      else if (f.name === "day") f.value = $("[name=day]", last).value;
      else f.value = "";
      const label = f.getAttribute("aria-label");
      if (label) f.setAttribute("aria-label", label.replace(/row \d+/, "row " + n));
    });
    last.after(row);
    recalc();
    return row;
  }
  if (bulk) {
    showRows(+read(ROWS_KEY) === 10 ? 10 : 5);
    // Each later row follows the date of the row above it until someone changes that row's date by hand.
    bulk.addEventListener("change", (ev) => {
      recalc();
      if (ev.target.name !== "day") return;
      const row = ev.target.closest(".bulk-row");
      row.dataset.dateSet = "1";
      let nx = row.nextElementSibling;
      while (nx && !nx.dataset.dateSet) { $("[name=day]", nx).value = ev.target.value; nx = nx.nextElementSibling; }
    });
    bulk.addEventListener("input", (ev) => {
      if (ev.target.tagName === "TEXTAREA") { ev.target.style.height = "auto"; ev.target.style.height = ev.target.scrollHeight + "px"; }
      recalc();
    });
    bulk.addEventListener("focusout", (ev) => {
      if (ev.target.name === "hours") { const h = tenths(ev.target.value); if (h) ev.target.value = H(h); recalc(); }
    });
  }

  // Single entry: hours stepper, chips, and the rounding hint.
  const single = document.getElementById("entry-single");
  const help = "Tenths of an hour (6 minutes). Type 1.2, 1:15 or 75m; partial tenths round up.";
  const clean = (s) => s.replace(/[<&>]/g, "");
  function singleHint() {
    const raw = $("#f-hours", single).value, h = tenths(raw);
    $("#hours-help", single).innerHTML = raw && h && H(h) !== raw.trim() ? `${clean(raw)} → <b>${H(h)} h</b>, rounded up to the next tenth.` : help;
    // The prototype's amount: hours × the attorney's rate on this matter, or No charge.
    const select = $("#f-matter", single), bill = $("#f-bill", single).checked;
    // A rate typed for this one entry comes before the matter's rate.
    const own = $("#f-entry-rate", single), typed = own && own.value.trim() !== "" ? Math.round(parseFloat(own.value) * 100) : NaN;
    const matterRate = rateOf(select), rate = Number.isFinite(typed) && typed >= 0 ? typed : matterRate;
    if (own) own.placeholder = matterRate ? (matterRate / 100).toFixed(2) : "Matter rate";
    $("#f-rate", single).textContent = !select.value ? "at your rate for this matter" : rate ? `at ${money(rate)}/hr${Number.isFinite(typed) ? " (this entry)" : ""}` : "no rate set for this matter yet";
    $("#f-amt", single).textContent = bill ? money(h && rate ? Math.round((h * rate) / 10) : 0, true) : "No charge";
    $("#f-calc", single).textContent = h ? `${H(h)} h${bill && rate ? ` × ${money(rate)}` : ""}` : "";
  }
  if (single) {
    single.addEventListener("input", singleHint);
    single.addEventListener("change", singleHint);
    $("#f-hours", single).addEventListener("blur", (ev) => { const h = tenths(ev.target.value); if (h) ev.target.value = H(h); singleHint(); });
  }

  // Quick entry: Today or Yesterday, the hour chips, and the hint.
  function quickHint() {
    const el = document.getElementById("quick-hint"), v = document.getElementById("quick-hours")?.value || "";
    if (!el) return;
    const h = tenths(v);
    el.innerHTML = !v ? "Hours in tenths: 1.2, 1:15 or 75m"
      : h === 0 ? "<b>0.0 h</b> (no charge only)"
      : h ? (H(h) === v.trim() ? `<b>${H(h)} h</b>` : `${clean(v)} → <b>${H(h)} h</b> (rounded up to the next tenth)`)
      : '<span style="color:var(--red)">Enter hours like 1.2, 1:15 or 75m</span>';
  }
  document.getElementById("quick-hours")?.addEventListener("input", quickHint);

  // Time entries: each filter applies as soon as it changes.
  $$("form[data-autosubmit] select").forEach((sel) => sel.addEventListener("change", () => sel.form.submit()));

  // Export CSV: the rows on screen, as the prototype exports them.
  function exportCsv() {
    const head = ["Date", "Attorney", "Matter", "Activity", "Description", "Hours", "Rate", "Amount", "Status"];
    const cell = (v) => (/[",\n]/.test(v) ? `"${v.replace(/"/g, '""')}"` : v);
    const lines = $$("#time-rows [data-csv]").map((row) => {
      const f = row.dataset.csv.split("\t");
      f[6] = (f[6] / 100).toFixed(2);
      f[7] = (f[7] / 100).toFixed(2);
      return f.map(cell).join(",");
    });
    const file = new Blob([[head.join(","), ...lines].join("\n") + "\n"], { type: "text/csv" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(file);
    link.download = "time-entries.csv";
    link.click();
  }

  document.addEventListener("click", (ev) => {
    if (ev.target.closest("[data-export-csv]")) { exportCsv(); return; }
    if (ev.target === overlay() && $$(".billing-app .drawer").some((d) => !d.hidden)) { closeDrawers(); return; }
    // A table row opens its matter, as the prototype's rows do; links and buttons inside it keep their own target.
    const row = ev.target.closest("tr[data-href]");
    if (row && !ev.target.closest("a, button")) { window.location.href = row.dataset.href; return; }
    // An unbilled entry of one's own (or any, for an Owner) opens the Edit drawer instead of its matter.
    const entry = ev.target.closest("a.erow[data-edit-id]");
    if (entry && entry.dataset.editId) { ev.preventDefault(); openEdit(entry.dataset); return; }
    const t = ev.target.closest("button, [data-new-entry]");
    if (!t) return;
    if (t.dataset.newExpense) { ev.preventDefault(); openExpense(); }
    else if (t.dataset.newEntry) { ev.preventDefault(); openDrawer(preferred()); }
    else if (t.dataset.commitMatter && single) {
      openDrawer("single");
      $("#f-matter", single).value = t.dataset.commitMatter;
      $("#f-date", single).value = t.dataset.commitDay;
      $("#f-desc", single).value = t.dataset.commitSubject;
      $("#f-hours", single).value = "";
      $("#f-activity", single).value = "";
      const rate = $("#f-entry-rate", single);
      if (rate) rate.value = "";
      singleHint();
      setTimeout(() => $("#f-hours", single).focus(), 30);
    }
    else if (t.dataset.entryMode) openDrawer(t.dataset.entryMode);
    else if (t.dataset.closeDrawer) closeDrawers();
    else if (t.dataset.bulkRows) showRows(+t.dataset.bulkRows);
    else if (t.dataset.bulkAdd) $("select", addRow())?.focus();
    else if (t.dataset.hours) { $("#f-hours", single).value = t.dataset.hours; singleHint(); }
    else if (t.dataset.step) {
      const f = $("#f-hours", single);
      f.value = H(Math.max(1, (tenths(f.value) || 0) + +t.dataset.step));
      singleHint();
    } else if (t.dataset.quickHours) { document.getElementById("quick-hours").value = t.dataset.quickHours; quickHint(); }
    else if (t.dataset.d && t.closest("#quick-date")) {
      document.getElementById("quick-day").value = t.dataset.d;
      $$("#quick-date button").forEach((b) => b.classList.toggle("on", b === t));
    }
  });
  document.addEventListener("keydown", (ev) => {
    if (ev.key === "Escape") closeDrawers();
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName || "");
    if (!typing && !ev.metaKey && !ev.ctrlKey && !ev.altKey && (ev.key === "n" || ev.key === "N") && $("[data-new-entry]")) {
      ev.preventDefault();
      openDrawer(preferred());
    }
    if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
      const open = $$(".billing-app .drawer").find((d) => !d.hidden);
      if (open) { ev.preventDefault(); $("form", open).requestSubmit(); }
    }
  });

  // Activity: the prototype's combobox list in place of the browser's datalist, which some browsers draw poorly or
  // not at all. It suggests the firm's activities as you type and still takes your own words. Without this script the
  // field keeps its datalist.
  function mountActivity(input) {
    const source = document.getElementById(input.getAttribute("list"));
    if (!source) return;
    const all = Array.from(source.options).map((o) => o.value).filter(Boolean);
    input.removeAttribute("list");
    input.setAttribute("role", "combobox");
    input.setAttribute("aria-autocomplete", "list");
    input.setAttribute("aria-expanded", "false");
    input.autocomplete = "off";
    const host = document.createElement("div");
    host.className = "combo";
    input.replaceWith(host);
    host.appendChild(input);
    const listId = (input.id || input.name || "activity") + "-options-" + Math.random().toString(36).slice(2, 8);
    input.setAttribute("aria-controls", listId);
    let list = null, hi = -1, opts = [];
    function close() { if (list) list.remove(); list = null; hi = -1; input.setAttribute("aria-expanded", "false"); input.removeAttribute("aria-activedescendant"); }
    function mark() {
      if (!list) return;
      Array.from(list.children).forEach((o, i) => { o.classList.toggle("hi", i === hi); o.setAttribute("aria-selected", String(i === hi)); });
      const on = list.children[hi];
      if (on) { input.setAttribute("aria-activedescendant", on.id); on.scrollIntoView({ block: "nearest" }); }
    }
    function open() {
      const q = input.value.trim().toLowerCase();
      opts = all.filter((a) => !q || a.toLowerCase().includes(q));
      if (!list) {
        list = document.createElement("div");
        list.className = "combo-list act-list";
        list.id = listId;
        list.setAttribute("role", "listbox");
        list.addEventListener("mousedown", (ev) => { const o = ev.target.closest(".combo-opt"); if (o) { ev.preventDefault(); choose(+o.dataset.i); } });
        host.appendChild(list);
      }
      list.replaceChildren(...opts.map((a, i) => {
        const o = document.createElement("div");
        o.className = "combo-opt";
        o.id = listId + "-" + i;
        o.dataset.i = String(i);
        o.setAttribute("role", "option");
        const b = document.createElement("b");
        b.textContent = a;
        o.appendChild(b);
        return o;
      }));
      if (!opts.length) { close(); return; }
      hi = q ? 0 : -1;
      input.setAttribute("aria-expanded", "true");
      mark();
    }
    function choose(i) { if (opts[i] === undefined) return; input.value = opts[i]; close(); input.dispatchEvent(new Event("input", { bubbles: true })); close(); }
    input.addEventListener("focus", open);
    input.addEventListener("click", () => { if (!list) open(); });
    input.addEventListener("input", (ev) => { if (ev.isTrusted) open(); });
    input.addEventListener("keydown", (ev) => {
      if (ev.key === "ArrowDown") { ev.preventDefault(); if (!list) open(); else { hi = Math.min(hi + 1, opts.length - 1); mark(); } }
      else if (ev.key === "ArrowUp" && list) { ev.preventDefault(); hi = Math.max(hi - 1, 0); mark(); }
      else if (ev.key === "Enter" && list && hi >= 0) { ev.preventDefault(); choose(hi); }
      else if (ev.key === "Escape" && list) { ev.stopPropagation(); close(); }
      else if (ev.key === "Tab" && list && hi >= 0 && input.value.trim()) { choose(hi); }
    });
    input.addEventListener("blur", () => setTimeout(close, 120));
  }
  $$('.billing-app input[list="activity-list"]').forEach(mountActivity);
})();
