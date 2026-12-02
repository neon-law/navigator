const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const test = require("node:test");
const { runInNewContext } = require("node:vm");

const script = readFileSync(join(__dirname, "../public/js/keyboard-shortcuts.js"), "utf8");

function openShortcutHelp() {
  const document = new EventTarget();
  const opener = { isConnected: true, focus: () => { document.activeElement = opener; } };
  const dialog = {
    id: "nav-shortcuts-dialog",
    open: false,
    hasAttribute(name) {
      return name === "open" && this.open;
    },
    querySelector() {
      return null;
    },
    showModal() {
      this.open = true;
      document.activeElement = this;
    },
    close() {
      this.open = false;
      const event = new Event("close");
      Object.defineProperty(event, "target", { value: this });
      document.dispatchEvent(event);
    },
  };
  const registry = { getAttribute: () => JSON.stringify([{ keys: "?", action: "help" }]) };
  Object.assign(document, {
    readyState: "loading",
    activeElement: opener,
    getElementById: (id) => id === dialog.id ? dialog : null,
    querySelector: () => null,
    querySelectorAll: (selector) => selector === "[data-nav-shortcuts]" ? [registry] : [],
  });
  runInNewContext(script, { document, window: {} });

  function press(key, { isComposing = false, handled = false } = {}) {
    const event = Object.assign(new Event("keydown", { cancelable: true }), {
      key,
      isComposing,
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      shiftKey: key === "?",
      repeat: false,
    });
    if (handled) {
      event.preventDefault();
    }
    document.dispatchEvent(event);
    return event;
  }

  press("?");
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, dialog);
  return { dialog, document, opener, press };
}

test("shortcut help leaves composing Escape alone", () => {
  const { dialog, document, press } = openShortcutHelp();
  const event = press("Escape", { isComposing: true });
  assert.equal(dialog.open, true);
  assert.equal(event.defaultPrevented, false);
  assert.equal(document.activeElement, dialog);
});

test("shortcut help leaves a question mark handled by another listener alone", () => {
  const { dialog, document, press } = openShortcutHelp();
  press("?", { handled: true });
  assert.equal(dialog.open, true);
  assert.equal(document.activeElement, dialog);
});

test("ordinary Escape and question mark close shortcut help and restore focus", () => {
  for (const key of ["Escape", "?"]) {
    const { dialog, document, opener, press } = openShortcutHelp();
    assert.equal(press(key).defaultPrevented, true);
    assert.equal(dialog.open, false);
    assert.equal(document.activeElement, opener);
  }
});
