class A {
  constructor() {
    this.v = 1;
  }
}
class B {
  constructor() {
    this.v = 2;
  }
}
class D extends A {
  constructor() {
    super(...[Object.setPrototypeOf(D, B)]);
  }
}
new D().v === 1 && new D().v === 2;
