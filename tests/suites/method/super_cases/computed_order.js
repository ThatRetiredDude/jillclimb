let events = 0, old = {};
let next = {
  get x() {
    events = events * 10 + 3;
    return this.y;
  },
  set x(v) {
    events = events * 10 + 5;
    this.y = v;
  },
};
let key = {
  toString() {
    events = events * 10 + 2;
    Object.setPrototypeOf(o, old);
    return "x";
  },
};
let o = {
  __proto__: old,
  y: 4,
  f() {
    return super[(events = 1, Object.setPrototypeOf(o, next), key)] +=
      (events = events * 10 + 4, 5);
  },
};
o.f() === 9 && o.y === 9 && events === 12345;
