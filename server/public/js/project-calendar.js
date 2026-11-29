// Load scheduled calls and other events from the authorized Project Calendar.
(async function () {
  const panel = document.querySelector("[data-project-calendar]");
  if (!panel) return;
  const status = panel.querySelector("[role=status]");
  const start = new Date();
  const end = new Date(start.getTime() + 30 * 86400000);
  try {
    const response = await fetch("/app/api/calendars/events", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-CSRF-Token": panel.dataset.csrf },
      body: JSON.stringify({ project_code: panel.dataset.projectCalendar, start, end }),
    });
    if (!response.ok) throw new Error();
    const events = await response.json();
    if (!Array.isArray(events)) throw new Error();
    const list = panel.querySelector("ul");
    for (const event of events) {
      const item = document.createElement("li");
      const date = event.start.dateTime ? new Date(event.start.dateTime).toLocaleString() : event.start.date;
      item.textContent = [date, event.summary || "Calendar event"].filter(Boolean).join(" · ");
      list.append(item);
    }
    status.textContent = events.length ? "" : "No scheduled events in the next 30 days.";
  } catch {
    status.textContent = "Scheduled events are unavailable.";
  }
})();
