"use strict";
let box = {}, alias, other, gen;
Object.defineProperty(globalThis, "capture", {
  set(x) {
    box.setter = () => x;
  },
});
function* delayed(f) {
  yield 1;
  return f();
}
function keep(callback) {
  other = callback;
}
function plain(n) {
  if (n) return plain(n - 1);
  return 0;
}
function f(n) {
  if (n === 7) {
    box.f = () => ++n;
    alias = () => n;
  }
  if (n === 6) keep(() => n);
  if (n === 5) {
    gen = delayed(() => n);
    gen.next();
  }
  if (n === 3) capture = n;
  if (n) return f(n - 1);
  return plain(128);
}
const dynamic = n => {
  if (n === 4) eval("box.g = () => n");
  if (n) return dynamic(n - 1);
  return f(12);
};
dynamic(12);
(() =>
  box.f() === 8 && alias() === 8 && other() === 6
  && gen.next().value === 5 && box.g() === 4 && box.setter() === 3);
