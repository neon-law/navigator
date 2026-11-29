// One native row works before the multiple-entry controls load.
(() => {
  const form = document.getElementById("billing-proposals");
  if (!form) return;
  const add = form.querySelector("#billing-add-row");
  const mode = document.getElementById("billing-mode");
  const total = form.querySelector("#billing-total");
  const storageKey = "navigator.time-entry-mode." + form.dataset.timekeeper;
  const rows = () => Array.from(form.querySelectorAll("fieldset"));
  const hasWork = row => ["project", "activity", "description", "hours"]
    .some(name => row.querySelector('[name="' + name + '"]').value.trim());

  function addRow() {
    const previous = rows().at(-1);
    const row = previous.cloneNode(true);
    for (const input of row.querySelectorAll("input, select")) {
      if (input.name === "request_id") input.value = crypto.randomUUID();
      else if (input.name === "day") input.value = previous.querySelector('[name="day"]').value;
      else input.value = "";
      input.setCustomValidity("");
    }
    row.querySelector("legend").textContent = "Time entry " + (rows().length + 1);
    previous.after(row);
    return row;
  }

  function resize() {
    const size = Number(mode.value);
    const existing = rows();
    existing.slice(size).filter(row => !hasWork(row)).forEach(row => row.remove());
    for (let i = rows().length; i < size; i++) addRow();
    const current = rows();
    current.forEach((row, index) => {
      row.querySelector("legend").textContent = current.length === 1 ? "Time entry" : "Time entry " + (index + 1);
    });
    add.hidden = size === 1;
  }

  try {
    const preferred = localStorage.getItem(storageKey);
    if (["1", "5", "10"].includes(preferred)) mode.value = preferred;
  } catch { /* Storage is optional. */ }
  document.getElementById("billing-entry-mode").hidden = false;
  resize();
  mode.addEventListener("change", () => {
    resize();
    // Persist only a layout preset. Work dates, narratives and hours stay in the form.
    const preset = mode.value === "10" ? "10" : mode.value === "5" ? "5" : "1";
    try { localStorage.setItem(storageKey, preset); } catch { /* Optional. */ }
  });
  add.addEventListener("click", () => addRow().querySelector("select").focus());
  form.addEventListener("input", event => {
    event.target.setCustomValidity?.("");
    if (event.target.name !== "hours") return;
    const tenths = rows().reduce((sum, row) =>
      sum + Math.round(Number(row.querySelector('[name="hours"]').value) * 10), 0);
    total.value = (tenths / 10).toFixed(1) + " hours";
  });
  form.addEventListener("submit", event => {
    const active = rows().filter(hasWork);
    const check = active.length ? active : [rows()[0]];
    for (const row of check) {
      for (const name of ["project", "description", "hours", "day"]) {
        const field = row.querySelector('[name="' + name + '"]');
        if (field.value.trim()) continue;
        event.preventDefault();
        field.setCustomValidity("Complete this row or clear it.");
        field.reportValidity();
        return;
      }
    }
  });
})();
