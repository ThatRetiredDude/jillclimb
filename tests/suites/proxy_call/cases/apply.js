let previous;
function target(a, b) {
  "use strict";
  return this + a + b;
}
const handler = {
  apply(f, receiver, args) {
    if (this !== handler || f !== target || receiver !== 2) throw 1;
    if (previous === args || !Array.isArray(args) || args.length !== 2) throw 2;
    previous = args;
    return Reflect.apply(f, receiver, args);
  },
};
const p = new Proxy(target, handler);
const args = { length: 2, 0: 3, 1: 4 };
Reflect.defineProperty(Array.prototype, "0", {
  set(x) {
    throw 3;
  },
});
Reflect.apply(p, 2, args) === 9 && Reflect.apply(p, 2, args) === 9;
