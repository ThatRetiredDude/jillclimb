let log = 0;
let old = {
  set x(v) {
    log = log * 10 + v;
  },
};
let key = {
  toString() {
    log = log * 10 + 3;
    return "x";
  },
};
let o = {
  __proto__: old,
  f() {
    return super[(log = 1, key)] =
      (log = 12, Object.setPrototypeOf(o, null), 4);
  },
};
o.f() === 4 && log === 1234;
