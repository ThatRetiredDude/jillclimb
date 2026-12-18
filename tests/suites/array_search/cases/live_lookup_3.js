let p = new Proxy(
  { length: 1 },
  {
    has() {
      return true;
    },
  },
);
Reflect.get = function() {
  throw 0;
};
Reflect.has = function() {
  throw 1;
};
Array.prototype.indexOf.call(p, undefined) === 0;
