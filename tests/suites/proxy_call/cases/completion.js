const marker = {};
function target(x) {
  "use strict";
  return this === undefined && x === marker;
}
const handler = {
  get apply() {
    throw marker;
  },
  construct() {
    throw marker;
  },
};
const p = new Proxy(target, handler);
try {
  p();
  throw 1;
} catch (e) {
  if (e !== marker) throw 2;
}
try {
  new p();
  throw 3;
} catch (e) {
  if (e !== marker) throw 4;
}
Reflect.defineProperty(handler, "apply", { value: 42 });
try {
  p();
  throw 5;
} catch (e) {
  if (!(e instanceof TypeError)) throw 6;
}
Reflect.defineProperty(handler, "apply", { value: null });
p(marker);
