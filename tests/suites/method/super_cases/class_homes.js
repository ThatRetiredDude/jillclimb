class C {
  x = super.v;
  constructor() {
    this.y = super.v + 1;
  }
  f() {
    return super.v + this.y;
  }
  static f() {
    return super.v;
  }
}
Object.setPrototypeOf(C.prototype, { v: 3 });
Object.setPrototypeOf(C, { v: 9 });
let c = new C();
c.x === 3 && c.f() === 7 && C.f() === 9;
