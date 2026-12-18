let log = "", proto = {};
let Parent = (function() {}).bind(null);
Object.defineProperty(Parent, "prototype", {
  get() {
    log += "p";
    return proto;
  },
});
class C extends (log += "h", Parent) {
  [log += "k"]() {}
  static done = (log += "f");
}
let bad = () => {}, error = false;
Object.defineProperty(bad, "prototype", {
  get() {
    log += "!";
  },
});
try {
  class D extends bad {
    [log += "!"]() {}
  }
} catch (e) {
  error = e.name === "TypeError";
}
error && C.done === "hpkf" && log === "hpkf"
  && Object.getPrototypeOf(C.prototype) === proto;
