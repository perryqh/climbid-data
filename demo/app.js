// climbid-data web demo: a static page over the pack's exported data.
// No build step: MapLibre GL JS and the PMTiles protocol come from a CDN,
// basemaps are read straight out of .pmtiles files with HTTP range requests.

const DATA = "data/";
const BASEMAPS = {
  imagery: { file: "imagery.pmtiles", attribution: "USGS The National Map; USDA NAIP" },
  topo: { file: "topo.pmtiles", attribution: "USGS The National Map" },
};
const NO_AREA = "__none__";

const protocol = new pmtiles.Protocol();
maplibregl.addProtocol("pmtiles", protocol.tile);

const absolute = (path) => new URL(path, window.location.href).href;
const fetchJSON = async (name) => {
  const res = await fetch(DATA + name);
  if (!res.ok) throw new Error(`${name}: HTTP ${res.status}`);
  return res.json();
};
const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else node.setAttribute(k, v);
  }
  for (const child of children) {
    if (child != null) node.append(child.nodeType ? child : document.createTextNode(String(child)));
  }
  return node;
};

function formatLength(m) {
  if (m == null) return "";
  return m < 1000 ? `${Math.round(m / 10) * 10} m` : `${(m / 1000).toFixed(1)} km`;
}

function approachCard(a, best) {
  const from = a.parking ? `from ${a.parking}` : "from parking";
  const parts = [formatLength(a.length_m)];
  if (a.gain_m >= 5) parts.push(`↑${a.gain_m} m`);
  if (a.loss_m >= 5) parts.push(`↓${a.loss_m} m`);
  const offTrail = a.off_trail_m >= 100 ? `, last ${Math.round(a.off_trail_m / 10) * 10} m off-trail` : "";
  if (best) {
    return el("div", { class: "approach" },
      el("div", { class: "big" }, `${Math.max(1, Math.round(a.minutes))} min`),
      el("div", {}, `${parts.join(" · ")} ${from}`),
      offTrail ? el("div", { class: "sub" }, offTrail.slice(2)) : null);
  }
  return el("div", { class: "approach alt" },
    `${Math.max(1, Math.round(a.minutes))} min · ${parts.join(" · ")} ${from}${offTrail}`);
}

function renderDetails(uuid, area, settings) {
  const details = document.getElementById("details");
  details.replaceChildren();
  if (area.path.length) details.append(el("p", { class: "crumbs" }, area.path.slice(1).join(" › ")));
  details.append(el("h2", {}, area.name));
  if (area.approaches.length) {
    area.approaches.forEach((a, i) => details.append(approachCard(a, i === 0)));
  } else {
    const why = area.status === "no_trail_nearby"
      ? `No mapped trail within ${settings.max_snap_m} m, so no approach is shown rather than a guess.`
      : "No approach found.";
    details.append(el("div", { class: "none" }, why));
  }
  if (area.climbs.length) {
    details.append(el("p", { class: "muted" }, `${area.climbs.length} climb${area.climbs.length === 1 ? "" : "s"}, left to right`));
    const list = el("ul", { class: "climbs" });
    for (const [name, grade, kind, safety] of area.climbs) {
      list.append(el("li", {},
        el("span", {}, name, safety ? el("span", { class: "badge", title: "Safety rating" }, safety) : null),
        el("span", { class: "grade" }, [grade, kind].filter(Boolean).join(" · "))));
    }
    details.append(list);
  }
  details.scrollTop = 0;
}

function boundsOf(features) {
  const b = new maplibregl.LngLatBounds();
  for (const f of features) {
    const g = f.geometry;
    if (g.type === "Point") b.extend(g.coordinates);
    else g.coordinates.forEach((c) => b.extend(c));
  }
  return b;
}

async function main() {
  const [summary, areas, geo] = await Promise.all([
    fetchJSON("pack.json"),
    fetchJSON("areas.json"),
    fetchJSON("pack.geojson"),
  ]);
  const s = summary.stats;
  document.getElementById("pack-name").textContent = summary.name;
  document.getElementById("stats").textContent =
    `${s.climbs.toLocaleString()} climbs in ${s.leaf_areas} crags · approaches for ${s.areas_with_approach} · ` +
    `${s.trail_edges.toLocaleString()} trail segments · ${s.parking_lots} parking lots · ${summary.generator}`;

  const [west, south, east, north] = summary.bbox;
  const sources = {
    // Basemap sources credit their own imagery; the pack credits the rest.
    pack: {
      type: "geojson",
      data: geo,
      attribution: summary.attribution.filter((a) => !a.includes("National Map")).join(" · "),
    },
  };
  for (const [id, b] of Object.entries(BASEMAPS)) {
    sources[id] = { type: "raster", url: "pmtiles://" + absolute(DATA + b.file), tileSize: 256, attribution: b.attribution };
  }
  const minutesColor = [
    "case",
    ["==", ["get", "status"], "ok"],
    ["step", ["get", "minutes"], "#2da44e", 15, "#bf8700", 30, "#d1580b", 45, "#cf222e"],
    "#8c959f",
  ];
  const map = new maplibregl.Map({
    container: "map",
    bounds: [[west, south], [east, north]],
    fitBoundsOptions: { padding: { top: 20, bottom: 20, left: window.innerWidth > 700 ? 380 : 20, right: 20 } },
    minZoom: 11,
    attributionControl: false,
    style: {
      version: 8,
      sources,
      layers: [
        { id: "background", type: "background", paint: { "background-color": "#dfe3e8" } },
        { id: "imagery", type: "raster", source: "imagery" },
        { id: "topo", type: "raster", source: "topo", layout: { visibility: "none" } },
        {
          id: "roads", type: "line", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "trail"], ["==", ["get", "class"], "road"]],
          paint: { "line-color": "#ffffff", "line-opacity": 0.55, "line-width": 1.5 },
        },
        {
          id: "trails", type: "line", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "trail"], ["==", ["get", "class"], "trail"]],
          paint: { "line-color": "#f2cc60", "line-opacity": 0.8, "line-width": 1.5, "line-dasharray": [2, 1] },
        },
        {
          id: "approach-alt", type: "line", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "approach"], [">", ["get", "rank"], 1], ["==", ["get", "area"], NO_AREA]],
          layout: { "line-cap": "round", "line-join": "round" },
          paint: { "line-color": "#ffffff", "line-width": 3, "line-opacity": 0.9, "line-dasharray": [1, 1.5] },
        },
        {
          id: "approach-casing", type: "line", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "approach"], ["==", ["get", "rank"], 1], ["==", ["get", "area"], NO_AREA]],
          layout: { "line-cap": "round", "line-join": "round" },
          paint: { "line-color": "#ffffff", "line-width": 7 },
        },
        {
          id: "approach-best", type: "line", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "approach"], ["==", ["get", "rank"], 1], ["==", ["get", "area"], NO_AREA]],
          layout: { "line-cap": "round", "line-join": "round" },
          paint: { "line-color": "#1f6feb", "line-width": 4 },
        },
        {
          id: "parking", type: "circle", source: "pack",
          filter: ["==", ["get", "kind"], "parking"],
          paint: {
            "circle-radius": ["interpolate", ["linear"], ["zoom"], 13, 3, 17, 7],
            "circle-color": "#1f6feb", "circle-stroke-color": "#fff", "circle-stroke-width": 1.5,
          },
        },
        {
          id: "areas", type: "circle", source: "pack",
          filter: ["==", ["get", "kind"], "area"],
          paint: {
            "circle-radius": ["interpolate", ["linear"], ["zoom"], 13, 3.5, 17, 8],
            "circle-color": minutesColor, "circle-stroke-color": "#fff", "circle-stroke-width": 1,
          },
        },
        {
          id: "area-selected", type: "circle", source: "pack",
          filter: ["all", ["==", ["get", "kind"], "area"], ["==", ["get", "uuid"], NO_AREA]],
          paint: { "circle-radius": 12, "circle-color": "rgba(0,0,0,0)", "circle-stroke-color": "#ffd33d", "circle-stroke-width": 3 },
        },
      ],
    },
  });
  // On phones the bottom of the screen belongs to the panel: no zoom
  // buttons (pinch works), scale and collapsed attribution go top-left.
  const narrow = window.innerWidth <= 700;
  if (!narrow) map.addControl(new maplibregl.NavigationControl({ showCompass: false }), "bottom-right");
  map.addControl(new maplibregl.ScaleControl({ unit: "metric" }), narrow ? "top-left" : "bottom-right");
  const attribution = new maplibregl.AttributionControl({ compact: true });
  map.addControl(attribution, narrow ? "top-left" : "bottom-right");
  if (narrow) map.once("load", () => attribution._container?.classList.remove("maplibregl-compact-show"));

  const areaFeatures = geo.features.filter((f) => f.properties.kind === "area");
  const approachesByArea = new Map();
  for (const f of geo.features) {
    if (f.properties.kind !== "approach") continue;
    if (!approachesByArea.has(f.properties.area)) approachesByArea.set(f.properties.area, []);
    approachesByArea.get(f.properties.area).push(f);
  }

  function select(uuid, { fly = true, animate = true } = {}) {
    const area = areas[uuid];
    if (!area) return;
    const byArea = ["==", ["get", "area"], uuid];
    map.setFilter("approach-alt", ["all", ["==", ["get", "kind"], "approach"], [">", ["get", "rank"], 1], byArea]);
    for (const id of ["approach-casing", "approach-best"]) {
      map.setFilter(id, ["all", ["==", ["get", "kind"], "approach"], ["==", ["get", "rank"], 1], byArea]);
    }
    map.setFilter("area-selected", ["all", ["==", ["get", "kind"], "area"], ["==", ["get", "uuid"], uuid]]);
    renderDetails(uuid, area, summary.approach);
    history.replaceState(null, "", `#area=${uuid}`);
    if (fly) {
      const point = areaFeatures.find((f) => f.properties.uuid === uuid);
      const lines = approachesByArea.get(uuid) || [];
      const best = lines.filter((f) => f.properties.rank === 1);
      const narrow = window.innerWidth <= 700;
      const padding = narrow
        ? { top: 60, bottom: window.innerHeight * 0.5, left: 30, right: 30 }
        : { top: 60, bottom: 60, left: 400, right: 60 };
      map.fitBounds(boundsOf(best.length ? best.concat(point) : [point]), {
        padding,
        maxZoom: 17,
        duration: animate ? 800 : 0,
      });
    }
  }

  map.on("click", "areas", (e) => select(e.features[0].properties.uuid, { fly: false }));
  const popup = new maplibregl.Popup({ closeButton: false, closeOnClick: false, offset: 8 });
  map.on("mousemove", "areas", (e) => {
    map.getCanvas().style.cursor = "pointer";
    const p = e.features[0].properties;
    const time = p.status === "ok" ? `${Math.max(1, Math.round(p.minutes))} min walk` : "no mapped trail nearby";
    popup.setLngLat(e.lngLat).setText(`${p.name} · ${time}`).addTo(map);
  });
  map.on("mouseleave", "areas", () => {
    map.getCanvas().style.cursor = "";
    popup.remove();
  });

  // Search: names aren't unique (boulders share wall names), so options
  // carry the parent area too.
  const options = new Map();
  for (const [uuid, a] of Object.entries(areas)) {
    const parent = a.path[a.path.length - 1];
    let label = parent ? `${a.name} — ${parent}` : a.name;
    while (options.has(label)) label += " ";
    options.set(label, uuid);
  }
  const datalist = document.getElementById("area-names");
  for (const label of [...options.keys()].sort((x, y) => x.localeCompare(y))) {
    datalist.append(el("option", { value: label }));
  }
  const search = document.getElementById("search");
  search.addEventListener("change", () => {
    const uuid = options.get(search.value);
    if (uuid) {
      select(uuid);
      search.blur();
    }
  });

  for (const button of document.querySelectorAll("#basemaps button")) {
    button.addEventListener("click", () => {
      for (const b of document.querySelectorAll("#basemaps button")) {
        const on = b === button;
        b.setAttribute("aria-pressed", String(on));
        map.setLayoutProperty(b.dataset.basemap, "visibility", on ? "visible" : "none");
      }
    });
  }

  map.on("load", () => {
    const fromHash = new URLSearchParams(window.location.hash.slice(1)).get("area");
    // Arriving from a shared link: jump straight to the area.
    if (fromHash && areas[fromHash]) select(fromHash, { animate: false });
    // Ready once everything for the first view has drawn (used by checks).
    map.once("idle", () => { document.body.dataset.ready = "true"; });
  });
  window.climbidDataMap = map; // handy for debugging from the console
}

main().catch((err) => {
  document.getElementById("details").replaceChildren(
    el("div", { class: "none" }, `Could not load the pack: ${err.message}`));
  console.error(err);
});
