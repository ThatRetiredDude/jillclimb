// Each window can show several trails. Keep all geometry local to its SVG.
export function trail(percent) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "trail");
  svg.setAttribute("viewBox", "0 0 380 140");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", `Ascent: ${percent}%`);

  function draw(tag, attrs) {
    const node = document.createElementNS(svg.namespaceURI, tag);
    for (const [key, value] of Object.entries(attrs))
      node.setAttribute(key, value);
    svg.append(node);
    return node;
  }
  const land = (fill, d) => draw("path", { fill, d });
  const snow = "#fff9e8";
  const orange = "#d64b19";
  const pine = "#184e49";

  land("#fcebd3", "M0 0H380V140H0Z");
  draw("circle", { cx: 76, cy: 47, r: 27, fill: "#ffb366" });
  land(
    snow,
    "M0 37H21Q27 27 34 33Q43 29 48 37H65L0 40ZM147 23H166Q177 12 186 22L208 24H147Z",
  );
  draw("path", {
    d: "M112 28q4 0 6 4q2-5 7-6M126 36q3 0 4 2q2-4 5-4",
    stroke: "#647b73",
  });

  land(
    "#cadaca",
    "M0 59L21 48 36 56 47 50 80 69 99 59 110 62 152 37 175 52 183 49 215 70 255 54 319 65 353 37 380 52V140H0Z",
  );
  land(snow, "M129 51L152 37 175 52 156 46 152 50 146 46Z");
  land(
    "#90b8ac",
    "M0 69L15 73 49 58 94 84 111 75 123 78 167 55 217 88 277 76 319 56 341 64 380 42V140H0Z",
  );
  land(
    "#61968b",
    "M0 90L52 99 102 88 133 91 183 73 195 74 222 55 231 56 273 31 306 63 316 64 347 89 380 68V140H0Z",
  );
  land(
    "#3d776f",
    "M273 31L306 63 316 64 347 89 380 68V117H213L249 91 286 86 265 73 280 66Z",
  );
  land(snow, "M231 56L273 31 306 63 282 51 283 57 268 48 251 60 255 52Z");
  land("#347465", "M0 81Q48 107 112 99T218 92Q320 114 380 75V140H0Z");
  land("#255f56", "M0 111Q44 107 108 121T257 111Q310 91 380 99V140H0Z");

  for (const [x, y, scale] of [
    [13, 119, 1.4],
    [34, 112, .84],
    [54, 111, .56],
    [306, 113, .75],
    [321, 108, 1.15],
    [355, 102, .86],
    [373, 110, 1.5],
  ]) {
    draw("path", {
      fill: pine,
      transform: `translate(${x} ${y}) scale(${scale})`,
      d: "M0 -37L-8 -20H-5L-11 -10H-7L-14 0H14L7 -10H11L5 -20H8Z",
    });
  }
  land(
    pine,
    "M0 108Q20 112 28 122L64 140H0ZM180 140Q226 134 292 112T380 95V140Z",
  );
  draw("path", { d: "M273 31V8", stroke: pine, "stroke-width": 2.5 });
  land(orange, "M274 8H296L291 14 296 20H274Z");

  // Use the same arc length for the completed stroke and its marker so
  // scrubbing in either direction lands on the exact checkpoint.
  const d =
    "M39 124C81 131 147 111 105 107S143 92 180 92S236 76 207 75S241 59 253 53Q269 46 273 31";
  draw("path", { d, stroke: snow, "stroke-width": 5.5 });
  draw("path", { d, stroke: pine, "stroke-dasharray": "2 5" });
  const route = draw("path", { d, stroke: orange, "stroke-width": 3.5 });
  const length = route.getTotalLength();
  const distance = length * percent / 100;
  route.setAttribute("stroke-dasharray", `${distance} ${length}`);
  const { x: cx, y: cy } = route.getPointAtLength(distance);
  draw("circle", {
    cx,
    cy,
    r: 8,
    fill: orange,
    stroke: snow,
    "stroke-width": 2.5,
  });
  draw("circle", { cx, cy, r: 3, fill: snow });
  return svg;
}
