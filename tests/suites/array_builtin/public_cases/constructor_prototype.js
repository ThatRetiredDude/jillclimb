let seen = 0,
  base = {},
  ctor = new Proxy(function() {}, {
    get(t, k, r) {
      if (k !== "prototype" || r !== ctor) throw 7;
      seen++;
      return base;
    },
  });
Reflect.get = function() {
  throw 8;
};
let a = Reflect.construct(Array, [1, 2], ctor);
let b = Reflect.construct(Array, [5], ctor);
Array.isArray(a) && seen === 2 && Object.getPrototypeOf(a) === base
  && a.length === 2 && a[1] === 2 && Object.getPrototypeOf(b) === base
  && b.length === 5 && !(0 in b);
