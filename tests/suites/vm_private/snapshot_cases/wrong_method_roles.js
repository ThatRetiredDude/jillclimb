class A {
  static #m(a, b) {
    return a + b;
  }
  static get #x() {
    return this.#m;
  }
  static set #x(v) {
    this.k = v;
  }
  static test() {
    this.#x = 1;
    return this.#x(this.k, 2);
  }
}
class B {
  static #m() {}
}
A;
