let trace = "", obj;
const proto = {
  toJSON: Date.prototype.toJSON,
  valueOf() {
    trace += "V";
    return 0;
  },
  get toISOString() {
    if (this !== obj) throw 1;
    trace += "G";
    return function() {
      if (this !== obj || arguments.length !== 0) throw 2;
      trace += "I";
      return Date.prototype.getTime.call(this);
    };
  },
};
const ctor = Date.bind(null);
Object.defineProperty(ctor, "prototype", {
  get() {
    trace += "P";
    return proto;
  },
});
const input = {
  valueOf() {
    trace += "A";
    return 42;
  },
};
obj = Reflect.construct(Date, [input], ctor);
JSON.stringify(obj) === "42" && trace === "APVGI";
