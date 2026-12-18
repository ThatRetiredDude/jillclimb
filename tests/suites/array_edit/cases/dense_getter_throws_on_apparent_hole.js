let t = {}, n = 0, h = 0;
let p = new Proxy(
  { length: 2 },
  {
    has() {
      h++;
      return false;
    },
    get(o, k) {
      if (k === "1") throw t;
      return o[k];
    },
  },
);
try {
  Array.prototype.toReversed.call(p);
} catch (e) {
  if (e === t) n++;
}
try {
  Array.prototype.with.call(p, 0, 8);
} catch (e) {
  if (e === t) n++;
}
n === 2 && h === 0;
