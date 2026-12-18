const t = new Temporal.PlainTime(1, 2, 3);
let depth = 128;
const opts = {
  get smallestUnit() {
    if (depth > 0) {
      depth -= 1;
      t.toString(opts);
    }
    return "minute";
  },
};
try {
  t.toString(opts) === "01:02" && depth === 0;
} catch (e) {
  false;
}
