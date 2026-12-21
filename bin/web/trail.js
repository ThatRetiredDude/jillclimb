import { trailFiles } from "./elements.js?v=BUILD";

// Original generated woodblock-style panorama and matching three-pose sprite.
// Share the decoded paintings across shadow roots and checkpoint restores.
async function paint(path, property) {
  let url;
  try {
    const response = await fetch(new URL(path, import.meta.url), {
      mode: "same-origin",
      redirect: "error",
    });
    if (!response.ok) return;
    url = URL.createObjectURL(await response.blob());
    const image = new Image();
    image.src = url;
    await image.decode();
    // The URL lives as long as the document that uses it.
    document.documentElement.style.setProperty(
      property,
      "url(\"" + url + "\")",
    );
  } catch {
    if (url) URL.revokeObjectURL(url);
  }
}
const requested = new Set();
function painting(props, key, property) {
  // Omission in a saved, value-only <trail> means the original painting.
  // Only resolve a bundled name, never use guest text as a fetch URL.
  const file = trailFiles.get(key);
  if ((props[key] ?? file) !== file) return;
  if (!requested.has(file)) {
    requested.add(file);
    paint(file + "?v=BUILD", property);
  }
  return `var(${property}, none)`;
}

const width = 1500, height = 1000, peak = [1146, 132];
const paper = "#fff1ce", ink = "#182f44", vermilion = "#d9370f";
// Follow the painted ledges and snowfields in the panorama's coordinates.
const ascent = [
  "M123 837 Q180 820 275 824 T410 808 Q476 778 569 764",
  "C650 750 790 713 721 707 S512 706 627 689",
  "C731 674 809 704 947 627 Q1026 586 1121 554",
  "C1218 522 1056 545 987 526 S1066 480 1148 451",
  "C1268 409 1264 372 1209 375 S961 453 936 438",
  "C889 411 1238 312 1234 299 C1231 288 1042 337 1034 321",
  "C1026 305 1199 246 1175 237 S1066 270 1095 238",
  "Q1153 191 " + peak.join(" "),
].join(" ");
const ramp = (n, start, end) =>
  Math.max(0, Math.min(1, (n - start) / (end - start)));

export function trail(percent, props = {}) {
  const panorama = painting(props, "data-panorama", "--ascent-paint");
  const climber = painting(props, "data-climber", "--ascent-climber");
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  svg.setAttribute("aria-hidden", "true");
  const viewport = document.createElement("div");
  viewport.append(svg);
  viewport.part.add("trail");
  viewport.setAttribute("role", "img");
  viewport.setAttribute("aria-label", `Ascent: ${percent}%`);
  const subject = !climber
    ? "A marker shows the current position."
    : percent === 100
    ? "The climber raises her walking stick beside the flag."
    : percent >= 55
    ? "The climber leans into the wind."
    : "A climber strides along the trail.";
  const scene = percent === 100
    ? "Stars fill the sky above the summit."
    : percent >= 55
    ? "Snow blows across the ridge."
    : !panorama
    ? "The trail winds up the mountain."
    : percent < 12
    ? "Golden larches surround a lakeside hut."
    : "Birds wheel over a granite ledge above the forest.";
  viewport.setAttribute("aria-description", subject + " " + scene);

  function draw(tag, attrs) {
    const node = document.createElementNS(svg.namespaceURI, tag);
    for (const [key, value] of Object.entries(attrs))
      node.setAttribute(key, value);
    svg.append(node);
    return node;
  }
  function layer(box, background, opacity = 1) {
    const div = document.createElement("div");
    div.style.height = "100%";
    div.style.background = background;
    draw("foreignObject", { ...box, opacity }).append(div);
  }

  const world = { width, height };
  // Keep the ridge, route and position visible while either painting loads,
  // and navigable if the files can't be fetched.
  draw("rect", { ...world, fill: paper });
  draw("path", {
    fill: "#a1beb9",
    d: "M0 420l170 -76 330 55 210 -70 300 90H1500V1000H0Z",
  });
  draw("path", {
    fill: "#527b80",
    d: "M0 797L330 769 520 568 790 454 1146 132 1302 238H1500V1000H0Z",
  });
  if (panorama) layer(world, panorama + " center / 100% 100%");

  const dusk = ramp(percent, 40, 100);
  layer(
    world,
    "linear-gradient(173deg, #10183e 2%, #442862cc 17%, #fa754c78 36%, #1b163d)",
    dusk,
  );
  if (dusk > .6) {
    let sky = "";
    for (let i = 1; i <= 66; ++i) {
      const x = (i * 227) % width;
      const ceiling = x > 1000 ? 112 : Math.min(310, 120 + (1146 - x) * .5);
      const y = ceiling * ((i * i * .173) % 1);
      sky += `M${x} ${y}h${i % 6 ? .1 : 1.2} `;
    }
    draw("path", {
      d: sky,
      stroke: paper,
      "stroke-width": 1.4,
      opacity: ramp(dusk, .6, 1),
    });
  }

  const trace = attrs => draw("path", { d: ascent, ...attrs });
  const path = trace({
    stroke: ink,
    "stroke-width": 4,
    "stroke-dasharray": "3 13",
    opacity: .45,
  });
  trace({
    stroke: paper,
    "stroke-width": 1.5,
    "stroke-dasharray": "3 13",
    opacity: .85,
  });
  // The completed stroke, boots and camera all sample the same arc length.
  const length = path.getTotalLength(), distance = length * percent / 100;
  if (distance) {
    const dash = { "stroke-dasharray": `${distance} ${length}` };
    trace({ ...dash, stroke: paper, "stroke-width": 6 });
    trace({ ...dash, stroke: vermilion, "stroke-width": 3.5 });
  }
  const { x, y } = path.getPointAtLength(distance);
  const done = percent === 100;
  const stride = percent < 55;
  const facing = done || path.getPointAtLength(distance + 3).x < x ? -1 : 1;
  const [px, py] = peak;
  const staff = { d: `M${px + 36} ${py + 21}l8 -78` };
  draw("path", { ...staff, stroke: ink, "stroke-width": 4 });
  draw("path", { ...staff, stroke: paper, "stroke-width": 1 });
  draw("path", {
    d: `M${px + 44} ${py - 57}q10 -5 20 1t25 0l-13 10 6 8q-16 3 -24 -2t-17 -1Z`,
    fill: vermilion,
  });

  draw("ellipse", { cx: x, cy: y, rx: 31, ry: 4, fill: ink, opacity: .45 });
  draw("ellipse", {
    cx: x,
    cy: y,
    rx: 6,
    ry: 2,
    fill: vermilion,
    stroke: paper,
  });
  const pose = done ? "100%" : stride ? "0%" : "50%";
  // Sprite frames are registered at boot level. Figures recede with the ridge.
  const scale = 1.48 - percent / 220;
  if (climber)
    layer({
      x: -44,
      y: -110,
      width: 88,
      height: 110,
      filter: `drop-shadow(${-facing}px -0.5px 0.4px #fff0bd) brightness(1.14)`,
      transform: `translate(${x} ${y}) scale(${facing * scale} ${scale})`,
    }, `${climber} ${pose} bottom / 300% 100%`);

  // Measure the painting in units of the viewport's width. A taller
  // split reveals more of the valley; landmarks keep their proportions.
  const frame = 980;
  const left = Math.max(0, Math.min(width - frame, x - frame * .62));
  const units = n => (n * 100 / frame) + "cqw";
  svg.style.width = units(width);
  svg.style.height = units(height);
  svg.style.left = units(-left);
  svg.style.top = `clamp(100% - ${units(height)}, 82% - ${units(y)}, 0px)`;

  if (stride && percent >= 12) {
    for (const [dx, dy, size, bank] of [
      [0, 0, .6, -14],
      [-42, 18, .4, 23],
      [14, 36, .3, 8],
    ])
      draw("path", {
        transform: `translate(${left + 170 + percent + dx} ${
          y - 192 + dy
        }) rotate(${bank}) scale(${size})`,
        d: "M-2 0Q-16 -22 -38 -18Q-22 -13 -15 -4L-5 3L-8 11L0 7L2 9L3 2L14 0Q27 -9 38 -8Q20 -15 2 -2Q0 -5 -2 0Z",
        fill: ink,
        stroke: paper,
        "stroke-width": .65,
      });
  } else if (!stride && !done) {
    // Seed the gust from altitude so two windows see identical weather.
    let flakes = "";
    for (let i = 0; i < 180; ++i) {
      const dx = left + (i * 199 + percent * 23) % frame;
      const dy = (i * i * 37 + percent * 7) % height;
      if (Math.abs(dx - x) < 38 && dy < y && dy > y - 70) continue;
      flakes += `M${dx} ${dy}l${3 + i % 9} -3 `;
    }
    draw("path", {
      d: flakes,
      stroke: paper,
      "stroke-width": 1.5,
      opacity: .65 * ramp(percent, 54, 70) * ramp(percent, 100, 91),
    });
  }
  return viewport;
}
