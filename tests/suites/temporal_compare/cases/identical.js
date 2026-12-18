const cmp = Temporal.Duration.compare;
const d = new Temporal.Duration(0, 1), stop = {};
Object.defineProperty(d, "months", {
  get() {
    throw 1;
  },
});
let a, b, c, e;
try {
  cmp(d, d, 5);
} catch (err) {
  a = err instanceof TypeError;
}
try {
  cmp(d, d, {
    get relativeTo() {
      throw stop;
    },
  });
} catch (err) {
  b = err === stop;
}
try {
  cmp(d, d, { relativeTo: "bad" });
} catch (err) {
  c = err instanceof RangeError;
}
try {
  cmp(d, "P30D");
} catch (err) {
  e = err instanceof RangeError;
}
a && b && c && e && cmp(d, "P1M") === 0;
