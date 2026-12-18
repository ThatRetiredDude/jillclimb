let total = 0;
class A {
  constructor(x) {
    this.n = x;
    this.target = new.target;
    total += x;
  }
}
class B extends A {
  #v = this.n + 1;
  read() {
    return this.#v;
  }
  constructor() {
    return { enter: x => super(x), get: () => this };
  }
}
let pending = new B();
