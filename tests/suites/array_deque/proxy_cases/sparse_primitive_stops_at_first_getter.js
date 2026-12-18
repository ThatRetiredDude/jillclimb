let a = Array.prototype,
  p = Number.prototype,
  x = {},
  y = {},
  s = false,
  u = false;
Object.defineProperty(p, "length", { value: 9007199254740990 });
Object.defineProperty(p, "0", {
  get() {
    throw x;
  },
});
Object.defineProperty(p, "9007199254740989", {
  get() {
    throw y;
  },
});
try {
  a.shift.call(7);
} catch (e) {
  s = e === x;
}
try {
  a.unshift.call(7, 5);
} catch (e) {
  u = e === y;
}
s && u;
