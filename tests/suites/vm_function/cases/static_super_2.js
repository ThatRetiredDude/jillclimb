class A {
  static get v() {
    return this.n;
  }
}
class B extends A {
  static n = 3;
  static x = eval("super.v");
  static {
    this.y = eval("super.v");
  }
}
B.x === 3 && B.y === 3;
