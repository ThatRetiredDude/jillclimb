const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
let trace = "";
const marker = {};
let stop = false;
const proxy = new Proxy(
  {},
  {
    get(t, k, receiver) {
      if (receiver !== object) throw 1;
      trace += k + " ";
      if (stop && k === "ignoreCase") throw marker;
      return true;
    },
  },
);
const object = {
  get hasIndices() {
    trace += "d ";
    Object.setPrototypeOf(object, proxy);
    return true;
  },
};
const first = flags.call(object);
stop = true;
let thrown;
try {
  flags.call(object);
} catch (e) {
  thrown = e;
}
first === "dgimsuvy" && thrown === marker
  && trace
    === "d global ignoreCase multiline dotAll unicode unicodeSets sticky d global ignoreCase ";
