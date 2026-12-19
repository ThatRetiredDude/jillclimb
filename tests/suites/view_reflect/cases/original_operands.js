var a = new Uint8Array(1);
function define(target, name) {
  var attrs = { value: 1 };
  var args = [target, {
    toString() {
      args[2] = { value: 255 };
      attrs.value = 2;
      return name;
    },
  }, attrs];
  Reflect.apply(Object.defineProperty, null, args);
  return target[name] === 2;
}
Object.defineProperty(a, "receiver", {
  get() {
    "use strict";
    return this;
  },
});
var key = {
  toString() {
    return "receiver";
  },
};
define(a, "0") && define(a, "x") && define({}, "x")
  && Reflect.get(a, key) === a && Reflect.get(a, key, undefined) === undefined;
