// Tooltip text mirrors the control's accessible name and remains available even before hydration.
const projectAction = ".project-toolbar__control";

document.addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  for (const control of document.querySelectorAll(`${projectAction}:is(:hover, :focus-visible)`)) {
    control.setAttribute("data-tooltip-dismissed", "");
  }
});

function resetProjectTooltip(event) {
  const control = event.target.closest(projectAction);
  const from = event.relatedTarget;
  if (control && (!(from instanceof Node) || !control.contains(from))) {
    control.removeAttribute("data-tooltip-dismissed");
  }
}

document.addEventListener("pointerover", resetProjectTooltip);
document.addEventListener("focusin", resetProjectTooltip);
