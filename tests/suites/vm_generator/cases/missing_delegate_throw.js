var it = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return {};
  },
  return(...xs) {
    throw xs.length + 12;
  },
};
function* f() {
  yield* it;
}
var g = f(), caught = 0;
g.next();
try {
  g.throw(99);
} catch (e) {
  caught = e;
}
it.next = function() {
  throw 3;
};
it.throw = function() {
  throw 8;
};
try {
  f().next();
} catch (e) {
  caught += e;
}
g.next().done && caught === 15;
