var C = Intl.DateTimeFormat, trace = "", define = Reflect.defineProperty;
var base = Object.create(C.prototype), key;
var obj = new Proxy(base, {
  getPrototypeOf(t) {
    trace += "p";
    return C.prototype;
  },
  defineProperty(t, k, d) {
    trace += "d";
    if (d.enumerable || d.configurable || d.writable || typeof k !== "symbol")
      throw 1;
    key = k;
    return define(t, k, d);
  },
  get(t, k, r) {
    trace += "g";
    if (k !== key || r !== obj) throw 2;
    return base[key];
  },
});
function poison() {
  throw 3;
}
Object.defineProperty(C, Symbol.hasInstance, { value: poison });
Reflect.get = Reflect.getPrototypeOf = Reflect.defineProperty = poison;
var options = {
  get year() {
    trace += "y";
    return "numeric";
  },
};
var result = C.call(obj, "en", options);
var format = Object.getOwnPropertyDescriptor(C.prototype, "format").get.call(
  obj,
);
var resolved = C.prototype.resolvedOptions.call(obj);
result === obj && trace === "ypdpgpg" && format(0) === "1970"
  && resolved.year === "numeric";
