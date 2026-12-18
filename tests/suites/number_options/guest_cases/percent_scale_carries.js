const n = new Intl.NumberFormat("en", {
  notation: "compact",
  style: "percent",
});
const fixed = new Intl.NumberFormat("en", {
  notation: "compact",
  style: "percent",
  minimumFractionDigits: 1,
  maximumFractionDigits: 1,
});
const strip = new Intl.NumberFormat("en", {
  notation: "compact",
  style: "percent",
  trailingZeroDisplay: "stripIfInteger",
});
n.format("9.99499999999999999999999") === "999%"
  && n.format("9.99500000000000000000001") === "1.0K%"
  && strip.format("9.995") === "1K%"
  && n.format(10) === "1K%"
  && n.format("-9999.9999999999999999999") === "-1.0M%"
  && fixed.format(10) === "1.0K%";
