const set = Object.getOwnPropertyDescriptor(Error.prototype, "stack").set;
const obj = {
  set stack(v) {
    if (this === obj && v === "mine") throw obj;
  },
};
const child = Object.create(obj);
let count = 0;
try {
  set.call(obj, "mine");
} catch (e) {
  if (e === obj) count++;
}
try {
  set.call(Object.freeze({}), "x");
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  set.call(Object.freeze({ stack: "" }), "x");
} catch (e) {
  if (e instanceof TypeError) count++;
}
const p = new Proxy(
  {},
  {
    defineProperty() {
      return false;
    },
  },
);
try {
  set.call(p, "x");
} catch (e) {
  if (e instanceof TypeError) count++;
}
count === 4 && set.call(child, "own") === undefined && child.stack === "own";
