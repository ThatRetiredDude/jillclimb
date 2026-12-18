var it = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return {};
  },
};
function* f() {
  return 10 + (yield* it);
}
var g = f(), h = f();
g.next();
h.next();
