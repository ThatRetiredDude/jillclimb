let trace = "", value = 8;
const parent = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== object || k !== "toISOString") throw 1;
      trace += "G";
      return function() {
        if (this !== object || arguments.length !== 0) throw 2;
        trace += "I";
        return 9;
      };
    },
  },
);
const object = Object.create(parent);
Object.defineProperty(object, Symbol.toPrimitive, {
  value(hint) {
    if (hint !== "number" || this !== object) throw 3;
    trace += "N";
    return value;
  },
});
Object.defineProperty(object, "toJSON", { value: Date.prototype.toJSON });
Reflect.get = function() {
  throw 4;
};
if (JSON.stringify(object) !== "9") throw 5;
value = Infinity;
JSON.stringify(object) === "null" && trace === "NGIN";
