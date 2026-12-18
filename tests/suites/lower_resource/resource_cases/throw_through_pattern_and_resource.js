let order = 0, a = {}, b = {};
const it = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return {};
  },
  return() {
    order = 1;
    throw 8;
  },
};
function* f() {
  using x = {
    [Symbol.dispose]() {
      order = order * 10 + 2;
      throw b;
    },
  };
  let [y = yield 4] = it;
}
const g = f();
g.next();
try {
  g.throw(a);
} catch (e) {
  e.error === b && e.suppressed === a && g.next().done ? order : 0;
}
