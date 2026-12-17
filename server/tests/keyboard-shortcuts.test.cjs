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

function pageWith(shortcuts, elements) {
  const document = new EventTarget();
  const registry = { getAttribute: () => JSON.stringify(shortcuts) };
  Object.assign(document, {
    readyState: "complete",
    activeElement: null,
    getElementById: () => null,
    querySelector: (selector) => (elements[selector] || [])[0] || null,
    querySelectorAll: (selector) =>
      selector === "[data-nav-shortcuts]" ? [registry] : elements[selector] || [],
  });
  runInNewContext(script, { document, window: { setTimeout, clearTimeout } });
  return {
    document,
    press(key, target = document.body) {
      const event = Object.assign(new Event("keydown", { cancelable: true }), {
        key,
        isComposing: false,
        altKey: false,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        repeat: false,
      });
      Object.defineProperty(event, "target", { value: target });
      document.dispatchEvent(event);
      return event;
    },
  };
}

function focusable(document, name) {
  return { name, focus() { document.activeElement = this; } };
}

test("inbox keys move through rows and press the matching control", () => {
  let clicked = 0;
  const done = { click: () => { clicked += 1; } };
  const shortcuts = [
    { keys: "j", action: "focus_next", target: "rows", in_fields: false },
    { keys: "k", action: "focus_previous", target: "rows", in_fields: false },
    { keys: "e", action: "click", target: "done", in_fields: false },
    { keys: "n", action: "focus", target: "note", in_fields: false },
  ];
  const elements = { done: [done] };
  const page = pageWith(shortcuts, elements);
  const rows = [focusable(page.document, "a"), focusable(page.document, "b")];
  const note = focusable(page.document, "note");
  elements.rows = rows;
  elements.note = [note];

  page.press("j");
  assert.equal(page.document.activeElement, rows[0]);
  page.press("j");
  assert.equal(page.document.activeElement, rows[1]);
  page.press("j");
  assert.equal(page.document.activeElement, rows[1], "the last row stays focused");
  page.press("k");
  assert.equal(page.document.activeElement, rows[0]);

  assert.equal(page.press("e").defaultPrevented, true);
  assert.equal(clicked, 1);

  page.press("n");
  assert.equal(page.document.activeElement, note);
});

test("inbox keys do nothing while typing or when the control is absent", () => {
  let clicked = 0;
  const page = pageWith(
    [{ keys: "e", action: "click", target: "done", in_fields: false },
      { keys: "u", action: "click", target: "missing", in_fields: false }],
    { done: [{ click: () => { clicked += 1; } }] },
  );
  const field = { nodeType: 1, tagName: "TEXTAREA", isContentEditable: false, getAttribute: () => null };
  page.press("e", field);
  assert.equal(clicked, 0);
  page.press("u");
  assert.equal(clicked, 0);
});
