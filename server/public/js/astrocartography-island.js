// First-party boot script for the astrocartography MapLibre island.
//
// Enhances the island mount rendered by `AstrocartographyMapIsland`
// (webapp/src/astrocartography.rs): reads the inline
// `astro-map-island-data` payload (one GeoJSON FeatureCollection per
// person), loads the vendored MapLibre GL JS bundle named by the mount's
// `data-module-src`, and draws each person's lines on the Vesta style named
// by `data-style-href`.
//
// Progressive enhancement in both directions. Without JavaScript the mount
// ships empty and CSS `:empty` hides it — the SVG map is the whole
// experience. If the map cannot start (no WebGL, a blocked module), the
// failure is stated in the mount and the SVG frame is left untouched. Only
// after a successful boot does the script flag the mount `data-live`, which
// the stylesheet reads to retire the static frame.
//
// Birth-data privacy: the payload holds only computed geometry for the
// specimen instant. The island makes exactly one kind of cross-origin
// request — raster tiles from tile.openstreetmap.org, which carry zoom/x/y
// coordinates and nothing else.
(function () {
  "use strict";
  if (window.__navAstroIsland) return;
  window.__navAstroIsland = true;

  var MOUNT_SELECTOR = ".astro-map-island[data-module-src]";
  var DATA_ID = "astro-map-island-data";

  // Line styling keyed by the SVG fallback's style indices
  // (.astro-map-line-0 … astro-map-line-3 in theme.css). MapLibre
  // dasharray units are multiples of line-width (2), so `8 3` reads as
  // [4, 1.5]. Colors are the Vesta bronze palette (views::brand_presentation,
  // palette "vesta"), darkest for the meridians, lightest for the DSC.
  var ANGLE_STYLES = [
    { name: "mc", color: "#63411f", dasharray: null },
    { name: "ic", color: "#774d25", dasharray: [4, 1.5] },
    { name: "asc", color: "#cb925a", dasharray: [1.5, 1.5] },
    { name: "dsc", color: "#d2a171", dasharray: [5, 1.5, 1, 1.5] }
  ];

  function angleStyle(angle) {
    for (var i = 0; i < ANGLE_STYLES.length; i += 1) {
      if (ANGLE_STYLES[i].name === angle) return ANGLE_STYLES[i];
    }
    return null;
  }

  function layerId(personId, body, angle) {
    return "astro-lines-" + personId + "-" + body + "-" + angle;
  }

  function readPayload() {
    var el = document.getElementById(DATA_ID);
    if (!el) return null;
    try {
      // Dioxus wraps the JSON object in hydration markers. Select the object
      // without rewriting its contents: comment-like text in JSON strings is
      // data, and this value is parsed as JSON, never inserted as HTML.
      var text = el.textContent;
      var start = text.indexOf("{");
      var end = text.lastIndexOf("}");
      if (start < 0 || end < start) return null;
      return JSON.parse(text.slice(start, end + 1));
    } catch (error) {
      console.error("astrocartography island: unreadable payload", error);
      return null;
    }
  }

  function statusMessage(mount, text) {
    var p = mount.querySelector(".astro-map-island__status");
    if (!p) {
      p = document.createElement("p");
      p.className = "astro-map-island__status";
      p.role = "status";
      mount.appendChild(p);
    }
    p.textContent = text;
  }

  function showFailure(mount, text) {
    delete mount.dataset.live;
    statusMessage(mount, text);
    console.error("astrocartography island:", text);
  }

  function addLines(map, person) {
    var sourceId = "astro-lines-" + person.id;
    map.addSource(sourceId, { type: "geojson", data: person.geojson });
    (person.geojson.features || []).forEach(function (feature) {
      var style = angleStyle(feature.properties && feature.properties.angle);
      if (!style) return;
      var body = feature.properties.body;
      var layout = { "line-cap": "round", "line-join": "round" };
      var paint = { "line-color": style.color, "line-width": 2 };
      if (style.dasharray) paint["line-dasharray"] = style.dasharray;
      map.addLayer({
        id: layerId(person.id, body, style.name),
        type: "line",
        source: sourceId,
        filter: ["all", ["==", ["get", "body"], body], ["==", ["get", "angle"], style.name]],
        layout: layout,
        paint: paint
      });
    });
  }

  // All controls constrain the same layers. Recompute their intersection
  // whenever one changes so toggling an angle cannot reveal a hidden body.
  function isVisible(person, feature, visibility) {
    return visibility.persons[person.id] !== false &&
      visibility.bodies[feature.properties.body] !== false &&
      visibility.angles[feature.properties.angle] !== false;
  }

  function applyVisibility(map, persons, visibility) {
    persons.forEach(function (person) {
      (person.geojson.features || []).forEach(function (feature) {
        var properties = feature.properties;
        if (!properties) return;
        var id = layerId(person.id, properties.body, properties.angle);
        if (!map.getLayer(id)) return;
        var visible = isVisible(person, feature, visibility);
        map.setLayoutProperty(id, "visibility", visible ? "visible" : "none");
      });
    });
  }

  // The same body fieldset drives the Dioxus SVG and the plain-event island.
  function wireBodyToggles(visibility, refresh) {
    var boxes = document.querySelectorAll('input[name="astro-map-body"]');
    Array.prototype.forEach.call(boxes, function (box) {
      var apply = function () {
        visibility.bodies[box.value] = box.checked;
        refresh();
      };
      box.addEventListener("change", apply);
      apply();
    });
  }

  function buildAngleControls(mount, visibility, refresh) {
    var row = document.createElement("div");
    row.className = "astro-map-island__angles";
    ANGLE_STYLES.forEach(function (style) {
      var label = document.createElement("label");
      var box = document.createElement("input");
      box.type = "checkbox";
      box.name = "astro-map-island-angle";
      box.value = style.name;
      box.checked = true;
      box.addEventListener("change", function () {
        visibility.angles[style.name] = box.checked;
        refresh();
      });
      label.appendChild(box);
      label.appendChild(document.createTextNode(style.name.toUpperCase()));
      row.appendChild(label);
    });
    mount.appendChild(row);
  }

  function buildPersonControls(mount, persons, visibility, refresh) {
    if (persons.length < 2) return;
    var row = document.createElement("div");
    row.className = "astro-map-island__persons";
    persons.forEach(function (person) {
      var label = document.createElement("label");
      var box = document.createElement("input");
      box.type = "checkbox";
      box.name = "astro-map-island-person";
      box.value = person.id;
      box.checked = true;
      box.addEventListener("change", function () {
        visibility.persons[person.id] = box.checked;
        refresh();
      });
      label.appendChild(box);
      label.appendChild(document.createTextNode(person.label || person.id));
      row.appendChild(label);
    });
    mount.appendChild(row);
  }

  var STROKE_ID = "astro-aster-stroke";
  var PAINT_DURATION_MS = 900;
  var MERCATOR_LATITUDE_LIMIT = 85.05112878;

  // Clip a projected edge in parameter space. An edge wholly outside
  // either screen axis cannot contribute a visible brush stroke.
  function visibleRange(from, to, bounds) {
    var start = 0;
    var end = 1;
    for (var axis of ["x", "y"]) {
      var [low, high] = bounds[axis];
      var delta = to[axis] - from[axis];
      if (!delta) {
        if (from[axis] < low || from[axis] > high) return null;
      } else {
        var enter = (low - from[axis]) / delta;
        var exit = (high - from[axis]) / delta;
        start = Math.max(start, Math.min(enter, exit));
        end = Math.min(end, Math.max(enter, exit));
      }
    }
    return start < end ? [start, end] : null;
  }

  function projectedPoint(from, to, fraction) {
    return [
      from.x + (to.x - from.x) * fraction,
      from.y + (to.y - from.y) * fraction
    ];
  }

  function linePoint(map, screen) {
    var point = map.unproject(screen);
    return [point.lng, point.lat];
  }

  // Follow one visibly contiguous portion, retaining space for the pose.
  // Start each antimeridian member separately and pick its nearest world copy.
  function paintPath(map, geometry) {
    var center = map.getCenter();
    var screenCenter = map.project(center);
    var canvas = map.getCanvas();
    var marginX = Math.min(100, canvas.clientWidth / 4);
    var marginY = Math.min(96, canvas.clientHeight / 4);
    var bounds = {
      x: [marginX, canvas.clientWidth - marginX],
      y: [marginY, canvas.clientHeight - marginY]
    };
    var best = [];
    var nearest = Infinity;
    geometry.coordinates.forEach(function (segment) {
      var longitude = center.lng;
      var projected = segment.map(function (point) {
        longitude = point[0] + Math.round((longitude - point[0]) / 360) * 360;
        // Mercator sends the geographic poles to infinity. Clip only the
        // display path so they cannot generate non-finite screen positions.
        var latitude = Math.max(-MERCATOR_LATITUDE_LIMIT, Math.min(MERCATOR_LATITUDE_LIMIT, point[1]));
        return map.project([longitude, latitude]);
      });
      var path;
      for (var index = 1; index < projected.length; index += 1) {
        var from = projected[index - 1];
        var to = projected[index];
        var range = visibleRange(from, to, bounds);
        if (!range) {
          path = undefined;
          continue;
        }
        var [start, end] = range;
        if (!path || start > 0) path = [linePoint(map, projectedPoint(from, to, start))];
        path.push(linePoint(map, projectedPoint(from, to, end)));
        var [x, y] = projectedPoint(from, to, (start + end) / 2);
        var distance = Math.hypot(x - screenCenter.x, y - screenCenter.y);
        if (distance < nearest) {
          best = path;
          nearest = distance;
        }
        if (end < 1) path = undefined;
      }
    });
    return best;
  }

  function stroke(points) {
    return {
      type: "Feature",
      properties: {},
      geometry: { type: "MultiLineString", coordinates: points.length > 1 ? [points] : [] }
    };
  }

  function buildPainter(mount, map, maplibregl, persons, visibility) {
    var template = document.getElementById("astro-map-aster");
    if (!template) return null;

    var controls = document.createElement("div");
    controls.className = "astro-map-island__painter";
    var label = document.createElement("label");
    label.appendChild(document.createTextNode("Line for Aster"));
    var select = document.createElement("select");
    var choices = [];
    persons.forEach(function (person) {
      person.geojson.features.forEach(function (feature) {
        var option = document.createElement("option");
        var properties = feature.properties;
        option.value = String(choices.length);
        option.textContent = (persons.length > 1 ? person.label + " · " : "") +
          properties.body.replaceAll("_", " ") + " " + properties.angle.toUpperCase();
        select.appendChild(option);
        choices.push({ option: option, person: person, feature: feature });
      });
    });
    label.appendChild(select);
    controls.appendChild(label);
    var button = document.createElement("button");
    button.className = "astro-map-island__paint-button nav-btn";
    button.type = "button";
    button.textContent = "Paint line";
    controls.appendChild(button);
    mount.appendChild(controls);

    var motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    var selection;
    var path;
    var marker;
    var frame;
    var started;

    function stop() {
      if (frame !== undefined) window.cancelAnimationFrame(frame);
      frame = undefined;
      if (marker) marker.remove();
      marker = undefined;
      var source = map.getSource(STROKE_ID);
      if (source) source.setData(stroke([]));
    }

    function draw(progress) {
      var position = progress * (path.length - 1);
      var index = Math.floor(position);
      var tail = path[index];
      var points = path.slice(0, index + 1);
      if (position > index) {
        var next = path[index + 1];
        var fraction = position - index;
        tail = linePoint(map, projectedPoint(map.project(tail), map.project(next), fraction));
        points.push(tail);
      }
      map.getSource(STROKE_ID).setData(stroke(points));
      marker.setLngLat(tail);
    }

    function tick(now) {
      if (started === undefined) started = now;
      var progress = Math.min(1, (now - started) / PAINT_DURATION_MS);
      draw(progress);
      frame = progress < 1 ? window.requestAnimationFrame(tick) : undefined;
    }

    function finish() {
      if (frame === undefined) return;
      window.cancelAnimationFrame(frame);
      frame = undefined;
      draw(1);
    }

    function motionChanged() { if (motion.matches) finish(); }
    function visibilityChanged() { if (document.hidden) finish(); }

    function update() {
      var firstVisible;
      choices.forEach(function (choice, index) {
        choice.option.disabled = !isVisible(choice.person, choice.feature, visibility);
        if (!choice.option.disabled && firstVisible === undefined) firstVisible = String(index);
      });
      if (firstVisible === undefined || !select.value || choices[Number(select.value)].option.disabled) {
        select.value = firstVisible || "";
      }
      button.disabled = firstVisible === undefined;
      if (selection && selection.option.disabled) stop();
    }

    button.addEventListener("click", function () {
      if (button.disabled) return;
      stop();
      selection = choices[Number(select.value)];
      path = paintPath(map, selection.feature.geometry);
      if (path.length < 2) {
        statusMessage(mount, "Pan to bring the selected line into view.");
        return;
      }
      statusMessage(mount, "");
      if (!map.getSource(STROKE_ID)) {
        map.addSource(STROKE_ID, { type: "geojson", data: stroke([]) });
        map.addLayer({
          id: STROKE_ID,
          type: "line",
          source: STROKE_ID,
          layout: { "line-cap": "round", "line-join": "round" },
          paint: { "line-color": "#236b70", "line-width": 4 }
        });
      }
      var element = document.createElement("div");
      element.className = "astro-map-island__aster";
      element.appendChild(template.content.cloneNode(true));
      marker = new maplibregl.Marker({ element: element, anchor: "top-left" })
        .setLngLat(path[0]).addTo(map);
      started = undefined;
      if (motion.matches || document.hidden) draw(1);
      else frame = window.requestAnimationFrame(tick);
    });
    select.addEventListener("change", stop);
    motion.addEventListener("change", motionChanged);
    document.addEventListener("visibilitychange", visibilityChanged);
    update();
    return {
      update: update,
      remove: function () {
        stop();
        controls.remove();
        motion.removeEventListener("change", motionChanged);
        document.removeEventListener("visibilitychange", visibilityChanged);
      }
    };
  }

  function boot(mount, payload, maplibregl) {
    statusMessage(mount, "Loading the interactive map…");
    var map;
    var failed = false;
    var painter;
    try {
      map = new maplibregl.Map({
        container: mount,
        style: mount.dataset.styleHref,
        center: [0, 15],
        zoom: 1.2,
        attributionControl: { compact: false }
      });
    } catch (error) {
      showFailure(mount, "The interactive map could not start. The static map remains available.");
      return;
    }
    map.on("error", function () {
      // Tile or source errors degrade the basemap, not the lines; say so
      // once and leave the static map untouched as the alternative.
      failed = true;
      if (painter) painter.remove();
      painter = null;
      showFailure(mount, "Some map tiles failed to load. The static map remains available.");
    });
    map.on("remove", function () {
      if (painter) painter.remove();
    });
    map.on("load", function () {
      if (!failed) statusMessage(mount, "");
      var persons = payload.persons || [];
      persons.forEach(function (person) { addLines(map, person); });
      var visibility = {
        bodies: Object.create(null),
        angles: Object.create(null),
        persons: Object.create(null)
      };
      function refresh() {
        applyVisibility(map, persons, visibility);
        if (painter) painter.update();
      }
      buildPersonControls(mount, persons, visibility, refresh);
      buildAngleControls(mount, visibility, refresh);
      wireBodyToggles(visibility, refresh);
      if (!failed) {
        painter = buildPainter(mount, map, maplibregl, persons, visibility);
        mount.dataset.live = "true";
      }
    });
  }

  function start() {
    var mounts = document.querySelectorAll(MOUNT_SELECTOR);
    if (!mounts.length) return;
    var payload = readPayload();
    if (!payload || !payload.persons || !payload.persons.length) {
      Array.prototype.forEach.call(mounts, function (mount) {
        showFailure(mount, "The interactive map payload is missing or unreadable. The static map remains available.");
      });
      return;
    }
    Array.prototype.forEach.call(mounts, function (mount) {
      import(mount.dataset.moduleSrc)
        .then(function (maplibregl) { boot(mount, payload, maplibregl); })
        .catch(function (error) {
          showFailure(mount, "The interactive map module failed to load. The static map remains available.");
          console.error("astrocartography island:", error);
        });
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start);
  } else {
    start();
  }
})();
