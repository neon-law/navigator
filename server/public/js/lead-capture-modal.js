// Progressive enhancement for the home-page lead form.
//
// The trigger remains a normal /contact link when this script is unavailable.
// Native <dialog> supplies the modal's inert background and Escape behaviour;
// this layer adds focus placement and explicit focus restoration.
(function () {
  "use strict";

  function init() {
    var dialog = document.querySelector("[data-lead-modal]");
    var closeButton = dialog && dialog.querySelector("[data-lead-modal-close]");

    if (!dialog || !closeButton || typeof dialog.showModal !== "function") {
      return;
    }

    var lastFocused = null;

    function restoreFocus() {
      if (lastFocused && typeof lastFocused.focus === "function") {
        lastFocused.focus();
      }
      lastFocused = null;
    }

    function close() {
      if (!dialog.open) {
        return;
      }
      dialog.close();
      restoreFocus();
    }

    document.addEventListener("click", function (event) {
      var trigger = event.target.closest('[data-lead-modal-trigger], [data-lead-modal-links] a[href="/contact"]');

      if (!trigger || dialog.open || event.defaultPrevented ||
          event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) {
        return;
      }

      event.preventDefault();
      lastFocused = trigger;
      dialog.showModal();
      closeButton.focus();
    });

    closeButton.addEventListener("click", close);

    dialog.addEventListener("cancel", function (event) {
      event.preventDefault();
      close();
    });

    dialog.addEventListener("click", function (event) {
      if (event.target === dialog) {
        var bounds = dialog.getBoundingClientRect();
        if (event.clientX < bounds.left || event.clientX > bounds.right ||
            event.clientY < bounds.top || event.clientY > bounds.bottom) {
          close();
        }
      }
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
