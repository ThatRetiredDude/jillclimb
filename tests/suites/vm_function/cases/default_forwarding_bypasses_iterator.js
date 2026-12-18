class A {
  constructor(v) {
    this.v = v;
  }
}
class D extends A {}
class E extends A {
  constructor(...args) {
    super(...args);
  }
}
const saved = Array.prototype[Symbol.iterator];
Array.prototype[Symbol.iterator] = function() {
  throw 7;
};
const d = new D(42);
let saw = false;
try {
  new E(42);
} catch (e) {
  saw = e === 7;
}
Array.prototype[Symbol.iterator] = saved;
d.v === 42 && saw;
