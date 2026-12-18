let trace = "", proto, receiver, add = Map.prototype.set;
proto = new Proxy(
  {},
  {
    get(t, p, r) {
      trace += p;
      receiver = r;
      return add;
    },
  },
);
let ctor = new Proxy(function() {}, {
  get(t, p) {
    trace += p;
    return proto;
  },
});
let seq = {};
seq[Symbol.iterator] = function() {
  trace += "i";
  add = null;
  return [[1, 2], [3, 4]].values();
};
Reflect.get = null;
let m = Reflect.construct(Map, [seq], ctor);
trace === "prototypeseti" && receiver === m
  && Object.getPrototypeOf(m) === proto
  && Map.prototype.get.call(m, 1) === 2 && Map.prototype.get.call(m, 3) === 4;
