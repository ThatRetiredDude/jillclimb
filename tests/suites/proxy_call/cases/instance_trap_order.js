const marker = {};
const has = Symbol.hasInstance;
const ordinary = Function.prototype[has];
let trace = "", first = true;
const ctor = new Proxy(function() {}, {
  get(t, k, r) {
    if (r !== ctor) throw 1;
    if (k === has) {
      trace += "H";
      return ordinary;
    }
    if (k === "prototype") {
      trace += "P";
      return marker;
    }
    throw 2;
  },
});
const value = new Proxy(
  {},
  {
    getPrototypeOf() {
      trace += "V";
      if (first) {
        first = false;
        return value;
      }
      return marker;
    },
  },
);
const custom = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k !== has || r !== custom) throw 3;
      return function(x) {
        return this === custom && x === 17;
      };
    },
  },
);
Reflect.getPrototypeOf = Reflect.get = () => {
  throw 4;
};
!(3 instanceof ctor) && value instanceof ctor && 17 instanceof custom
  && trace === "HHPVV";
