const a = new Temporal.PlainTime(1, 23, 4);
const b = new Temporal.PlainTime(1, 23, 5, 500);
const o = { smallestUnit: "second", roundingMode: "ceil" };
a.until(b, o).seconds === 2 && a.since(b, o).seconds === -1
  && b.since(a, o).seconds === 2 && a.until(b).milliseconds === 500;
