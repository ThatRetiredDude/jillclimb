var a = new BigInt64Array([7n]), log = "";
var v = {
  valueOf() {
    log += " valueOf";
    return this;
  },
  toString() {
    log += " toString";
    return "-5";
  },
};
var d = new Proxy(
  { value: v, writable: true },
  {
    has(o, k) {
      log += " ?" + k;
      return k in o;
    },
    get(o, k, receiver) {
      if (receiver !== d) throw 1;
      log += " " + k;
      return o[k];
    },
  },
);
var key = {
  toString() {
    log += "key";
    return "0";
  },
};
var fields =
  " ?enumerable ?configurable ?value value ?writable writable ?get ?set";
var element = Reflect.defineProperty(a, key, d) && a[0] === -5n
  && log === "key" + fields + " valueOf toString";
log = "";
element && Object.defineProperty(a, "00", d) === a
  && log === fields && a["00"] === v && a[0] === -5n;
