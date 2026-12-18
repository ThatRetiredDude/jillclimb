let seen;
class A {
  get v() {
    return this.n;
  }
  static get v() {
    return this.n;
  }
}
class C extends A {
  static n = 42;
  n = 17;
  [(seen = o => #s in o, "p")]() {}
  static ok = seen(this) && this.#s() === 42;
  static #s() {
    return super.v;
  }
  #m() {
    return super.v;
  }
  *#g() {
    yield this.#m();
  }
  value() {
    return this.#g().next().value;
  }
}
class D extends C {}
let d = new D();
C.ok && !seen(D) && !seen(d) && d.value() === 17;
