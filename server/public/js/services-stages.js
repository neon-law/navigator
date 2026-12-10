"use strict";

// Priced stages: choosing a stage (a graph node, a chip, or a "what can come
// next" link) opens its card beside the graph. Without this script the
// `:target` rules in marketing-page.css open the card a link names.
(function () {
  document.querySelectorAll(".fm-stages").forEach(function (stages) {
    var cards = stages.querySelectorAll(".fm-stage-card");
    var controls = stages.querySelectorAll("[data-stage]");
    var phone = window.matchMedia("(max-width: 46rem)");
    stages.setAttribute("data-js", "");

    function show(id) {
      var open = !!id;
      stages.classList.toggle("is-open", open);
      cards.forEach(function (card) { card.classList.toggle("is-active", card.id === id); });
      controls.forEach(function (control) {
        control.classList.toggle("is-active", control.getAttribute("data-stage") === id);
      });
      if (open && phone.matches) {
        document.getElementById(id).scrollIntoView({ block: "nearest", behavior: "smooth" });
      }
    }

    stages.addEventListener("click", function (event) {
      var control = event.target.closest("[data-stage], [data-stage-close]");
      if (!control || !stages.contains(control)) return;
      event.preventDefault();
      var id = control.getAttribute("data-stage");
      show(id);
      history.replaceState(null, "", id ? "#" + id : window.location.pathname + window.location.search);
    });

    document.addEventListener("keydown", function (event) {
      if (event.key === "Escape") show(null);
    });

    var hashed = window.location.hash.slice(1);
    if (hashed && stages.querySelector("#" + CSS.escape(hashed) + ".fm-stage-card")) show(hashed);
  });
})();
