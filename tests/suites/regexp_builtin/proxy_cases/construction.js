let trace = "";
const ctor = RegExp;
const proto = Object.create(ctor.prototype);
const derived = new Proxy(Object.bind(null), {
  get(t, k, receiver) {
    if (k !== "prototype" || receiver !== derived) throw 1;
    trace += "P";
    return proto;
  },
});
const pattern = new Proxy(
  {},
  {
    get(t, k, receiver) {
      if (receiver !== pattern) throw 2;
      if (k === Symbol.match) {
        trace += "M";
        return true;
      }
      if (k === "constructor") {
        trace += "C";
        return ctor;
      }
      if (k === "source") {
        trace += "S";
        return {
          toString() {
            trace += "s";
            return "^abc$";
          },
        };
      }
      if (k === "flags") {
        trace += "F";
        return {
          toString() {
            trace += "f";
            return "ig";
          },
        };
      }
      throw 3;
    },
  },
);
Reflect.get = function() {
  throw 4;
};
RegExp = null;
const identity = ctor(pattern);
const r = Reflect.construct(ctor, [pattern], derived);
trace === "MCMSFPsf" && identity === pattern
  && Object.getPrototypeOf(r) === proto && r.flags === "gi" && r.test("ABC");
