let base = { x: 3 };
let home = {
  __proto__: base,
  f() {
    return () => super.x + this.y;
  },
};
let receiver = { y: 4, f: home.f };
let next = receiver.f();
delete home.f;
next();
