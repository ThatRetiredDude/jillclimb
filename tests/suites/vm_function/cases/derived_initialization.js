let order = "";
class A {
  x = (order += "a");
  constructor(a, b) {
    order += "b";
    this.sum = a + b;
    this.target = new.target;
  }
  get v() {
    return this.sum;
  }
}
class B extends A {
  #x = (order += "d", super.v);
  read() {
    return this.#x;
  }
}
class C extends B {
  constructor(v) {
    order += "c";
    let o = super(v, 2);
    this.same = o === this;
    order += "f";
  }
  seen = (order += "e", this.read());
}
let c = new C(40);
order === "cabdef" && c.target === C && c.same && c.seen === 42
  && Object.getPrototypeOf(c) === C.prototype;
