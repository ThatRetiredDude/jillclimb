var r = {
    get value() {
      throw 99;
    },
  },
  n = 0,
  args = 0;
var it = {
  [Symbol.iterator]() {
    return this;
  },
  next(...xs) {
    if (this !== it) throw 77;
    if (!n++) {
      args = xs.length;
      return r;
    }
    return { value: xs[0], done: true };
  },
};
function* f() {
  return 2 + (yield* it);
}
var g = f(), a = g.next(123);
it.next = function() {
  throw 44;
};
var b = g.next(40);
a === r && args === 1 && b.value === 42 && b.done && n === 2;
