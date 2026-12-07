// Run with: node --experimental-vm-modules --test server/tests/astrocartography-island.test.cjs
// Exercise the shipped boot script and its DOM events with a strict map adapter.
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { resolve } = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");
const source = readFileSync(resolve(__dirname, "../public/js/astrocartography-island.js"), "utf8");

class Element {
  constructor() { this.children = []; this.listeners = {}; this.dataset = {}; this.hidden = false; }
  appendChild(child) { this.children.push(child); }
  addEventListener(name, handler) { this.listeners[name] = handler; }
  querySelector(selector) {
    return this.children.find(child => selector === "." + child.className) || null;
  }
  click() { this.listeners.click(); }
  remove() { this.removed = true; }
  change(checked) { this.checked = checked; this.listeners.change(); }
  descendants() { return this.children.flatMap(child => [child, ...child.descendants()]); }
}

async function boot(payload, errorBeforeLoad = false, reducedMotion = false) {
  let ready;
  const mount = new Element();
  mount.dataset.moduleSrc = "test-map-module";
  const sun = new Element();
  sun.value = "sun";
  sun.checked = true;
  const maps = [];
  const frames = new globalThis.Map();
  let sequence = 0;
  const template = { content: { cloneNode: () => new Element() } };
  const motion = new Element();
  motion.matches = reducedMotion;
  motion.removeEventListener = () => {};
  const markers = [];
  class Marker {
    constructor(options) { this.options = options; markers.push(this); }
    setLngLat(point) { this.point = point; return this; }
    addTo(map) { this.map = map; return this; }
    remove() { this.removed = true; }
    get pixel() { return this.map.project(this.point); }
  }
  class Map {
    constructor() { this.layers = new globalThis.Map(); this.sources = {}; this.handlers = {}; this.scale = 1; this.pan = 0; maps.push(this); }
    on(event, handler) {
      this.handlers[event] = handler;
      if (event === "load") queueMicrotask(() => {
        if (errorBeforeLoad) this.handlers.error();
        handler();
      });
    }
    addSource(id, source) { this.sources[id] = { ...source, setData(data) { this.data = data; } }; }
    getSource(id) { return this.sources[id]; }
    project(point) {
      const [lng, lat] = Array.isArray(point) ? point : [point.lng, point.lat];
      return { x: 300 + lng * this.scale + this.pan, y: Math.abs(lat) >= 90 ? Math.sign(lat) * Infinity : 200 + lat * this.scale };
    }
    unproject([x, y]) { return { lng: (x - 300 - this.pan) / this.scale, lat: (y - 200) / this.scale }; }
    getCanvas() { return { clientWidth: 600, clientHeight: 400 }; }
    getCenter() { return { lng: 0, lat: 0 }; }
    addLayer(layer) {
      assert.equal(layer.layout["line-dasharray"], undefined, "dash arrays are paint properties");
      assert.ok(Object.keys(layer.layout).every(key => ["line-cap", "line-join"].includes(key)));
      this.layers.set(layer.id, layer);
    }
    getLayer(id) { return this.layers.get(id); }
    setLayoutProperty(id, key, value) { this.getLayer(id).layout[key] = value; }
  }
  // A real module namespace satisfies vm's dynamic-import contract without
  // rewriting the production source or exposing its private functions.
  const key = "__astroTestMap" + Math.random().toString(36).slice(2);
  globalThis[key] = { Map, Marker };
  const moduleUrl = "data:text/javascript," + encodeURIComponent(
    `export const { Map, Marker } = globalThis[${JSON.stringify(key)}];`
  );
  const document = {
    readyState: "loading",
    getElementById: id => id === "astro-map-aster" ? template : ({ textContent: payload }),
    hidden: false,
    removeEventListener: () => {},
    querySelectorAll: selector => selector.startsWith("input") ? [sun] : [mount],
    addEventListener: (name, handler) => { ready = handler; },
    createElement: () => new Element(),
    createTextNode: text => Object.assign(new Element(), { textContent: text })
  };
  const script = new vm.Script(source, { importModuleDynamically: () => import(moduleUrl) });
  script.runInNewContext({
    window: {
      matchMedia: () => motion,
      requestAnimationFrame: cb => { frames.set(++sequence, cb); return sequence; },
      cancelAnimationFrame: id => frames.delete(id)
    },
    document, console
  });
  ready();
  await new Promise(resolve => setImmediate(resolve));
  delete globalThis[key];
  return {
    mount, sun, map: maps[0], markers, frames, motion,
    frame(time) {
      const pending = [...frames.values()];
      frames.clear();
      pending.forEach(cb => cb(time));
    }
  };
}

function persons() {
  return ["first", "second"].map(id => ({
    id, label: id,
    geojson: { type: "FeatureCollection", features: ["mc", "ic", "asc", "dsc"].map(angle => ({
      type: "Feature", properties: { body: "sun", angle },
      geometry: { type: "MultiLineString", coordinates: [[[0, 0], [1, 1]]] }
    })) }
  }));
}

test("all four angles load with valid paint and combined body, angle and person visibility", async () => {
  const { mount, sun, map } = await boot(JSON.stringify({ persons: persons() }));
  assert.equal(mount.dataset.live, "true");
  assert.equal(map.layers.size, 8);
  assert.deepEqual(Array.from(map.layers.values()).filter(layer => layer.paint["line-dasharray"]).length, 6);
  const control = (name, value) => mount.descendants().find(el => el.name === name && el.value === value);
  const mc = control("astro-map-island-angle", "mc");
  const first = control("astro-map-island-person", "first");
  const visibility = id => map.getLayer(id).layout.visibility;
  sun.change(false);
  mc.change(false);
  mc.change(true);
  assert.equal(visibility("astro-lines-first-sun-mc"), "none", "angle cannot reveal a hidden body");
  sun.change(true);
  mc.change(false);
  sun.change(false);
  sun.change(true);
  assert.equal(visibility("astro-lines-first-sun-mc"), "none", "body cannot reveal a hidden angle");
  first.change(false);
  mc.change(true);
  assert.equal(visibility("astro-lines-first-sun-mc"), "none", "angle cannot reveal a hidden person");
  assert.equal(visibility("astro-lines-second-sun-mc"), "visible");
  first.change(true);
  assert.equal(visibility("astro-lines-first-sun-mc"), "visible");
});

test("hydration wrappers do not alter comment-like text inside JSON values", async () => {
  const data = persons();
  data[0].label = "<!-- preserved data -->";
  const payload = JSON.stringify({ persons: data });
  const { mount, map } = await boot("<!--node-id0-->" + payload + "<!--node-id1-->");
  assert.equal(mount.dataset.live, "true");
  assert.equal(map.layers.size, 8);
  assert.ok(mount.descendants().some(el => el.textContent === "<!-- preserved data -->"));
});

test("tile errors restore the static fallback before and after map load", async () => {
  for (const early of [false, true]) {
    const { mount, map } = await boot(JSON.stringify({ persons: persons() }), early);
    if (!early) {
      assert.equal(mount.dataset.live, "true");
      map.handlers.error();
    }
    assert.notEqual(mount.dataset.live, "true", "CSS must reveal the SVG fallback");
    assert.match(mount.querySelector(".astro-map-island__status").textContent, /static map remains available/);
    assert.equal(map.layers.size, 8, "calculated layers remain available in the degraded map");
  }
});


test("Aster stays at the painted tip when the map pans and zooms", async () => {
  const { mount, map, markers, frame, sun } = await boot(JSON.stringify({ persons: persons() }));
  mount.descendants().find(el => el.className?.includes("astro-map-island__paint-button")).click();
  frame(0);
  frame(350);
  const marker = markers[0];
  const painted = map.getSource("astro-aster-stroke").data.geometry.coordinates[0];
  assert.deepEqual(Array.from(marker.point), Array.from(painted.at(-1)));
  assert.ok(marker.point[0] > 0 && marker.point[0] < 1);
  const before = marker.pixel;
  map.pan = 75;
  map.scale = 4;
  assert.notDeepEqual(marker.pixel, before);
  assert.deepEqual(marker.pixel, map.project(painted.at(-1)));
  sun.change(false);
  assert.equal(marker.removed, true);
});

test("reduced motion paints immediately and map failure removes the overlay", async () => {
  const { mount, map, markers, frames } = await boot(JSON.stringify({ persons: persons() }), false, true);
  mount.descendants().find(el => el.className?.includes("astro-map-island__paint-button")).click();
  assert.equal(frames.size, 0);
  const painted = map.getSource("astro-aster-stroke").data.geometry.coordinates[0];
  assert.deepEqual(Array.from(markers[0].point), Array.from(painted.at(-1)));
  map.handlers.error();
  assert.equal(markers[0].removed, true);
  assert.notEqual(mount.dataset.live, "true");
  assert.match(mount.querySelector(".astro-map-island__status").textContent, /static map remains available/);
});

test("painting stays within one antimeridian member and finishes when reduced motion turns on", async () => {
  const data = persons();
  data[0].geojson.features[0].geometry.coordinates = [
    [[179, 0], [-180, 1]],
    [[-180, 1], [-179, 2]]
  ];
  const { mount, map, markers, frame, frames, motion } = await boot(JSON.stringify({ persons: data }));
  mount.descendants().find(el => el.className?.includes("astro-map-island__paint-button")).click();
  frame(0);
  frame(450);
  const coordinates = () => map.getSource("astro-aster-stroke").data.geometry.coordinates;
  const [partial] = coordinates();
  assert.ok(Math.abs(partial[1][0] - partial[0][0]) < 1);
  motion.matches = true;
  motion.listeners.change();
  assert.equal(frames.size, 0);
  assert.equal(coordinates().length, 1);
  const [finished] = coordinates();
  assert.equal(finished.length, 2);
  assert.equal(Math.abs(finished[1][0] - finished[0][0]), 1);
  assert.deepEqual(Array.from(markers[0].point), Array.from(finished[1]));
});


test("Aster paints the visible part of a line that extends beyond the viewport", async () => {
  const data = persons();
  data[0].geojson.features[0].geometry.coordinates = [[[0, -90], [0, 90]]];
  const { mount, map, markers } = await boot(JSON.stringify({ persons: data }), false, true);
  map.scale = 5;
  mount.descendants().find(el => el.className?.includes("astro-map-island__paint-button")).click();
  const { y } = markers[0].pixel;
  assert.ok(y > 0 && y < map.getCanvas().clientHeight, "the brush must finish inside the viewport");
});
