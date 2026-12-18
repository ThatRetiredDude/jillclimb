let depth = 128;
const f = new Intl.DurationFormat();
const d = Temporal.Duration.from("PT1S");
const input = {
  get seconds() {
    if (depth > 0) {
      depth--;
      return f.format(input) === "1 sec" ? 1 : 0;
    }
    return d.toLocaleString("en", { style: "digital" }) === "0:00:01" ? 1 : 0;
  },
};
try {
  f.format(input) === "1 sec" && depth === 0;
} catch (e) {
  false;
}
