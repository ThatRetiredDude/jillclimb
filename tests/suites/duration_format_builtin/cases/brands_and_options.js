const f = new Intl.DurationFormat("en-u-nu-mathbold", {
  numberingSystem: "latn",
  style: "digital",
  fractionalDigits: 2.99,
});
const r = f.resolvedOptions();
const keys = Object.keys(r);
const units = [
  "years",
  "months",
  "weeks",
  "days",
  "hours",
  "minutes",
  "seconds",
  "milliseconds",
  "microseconds",
  "nanoseconds",
];
let ordered = keys.length === 24 && keys[0] === "locale"
  && keys[1] === "numberingSystem"
  && keys[2] === "style" && keys[23] === "fractionalDigits";
for (let i = 0; i < 10; i++) {
  ordered = ordered && keys[2 * i + 3] === units[i]
    && keys[2 * i + 4] === units[i] + "Display";
}
r.locale === "en" && r.numberingSystem === "latn" && r.hours === "numeric"
  && r.minutes === "2-digit"
  && r.milliseconds === "numeric" && r.nanosecondsDisplay === "auto"
  && r.fractionalDigits === 2
  && r !== f.resolvedOptions()
  && !("fractionalDigits" in new Intl.DurationFormat().resolvedOptions())
  && ordered;
