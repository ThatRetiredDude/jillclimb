let base = {
  get x() {
    return this.n;
  },
  f(d) {
    return this.n + d;
  },
};
let home = {
  __proto__: base,
  n: 1,
  f() {
    return super.x + (super.f)(2) + super["f"]?.(3);
  },
};
let copy = { __proto__: null, n: 7, f: home.f };
let result = copy.f();
Object.setPrototypeOf(home, {
  x: 1,
  f() {
    return 2;
  },
});
result === 26 && copy.f() === 5;
