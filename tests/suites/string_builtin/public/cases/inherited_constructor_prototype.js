var target = (function() {}).bind(null);
var parent = {}, selected = {}, log = "";
Object.setPrototypeOf(target, parent);
Object.defineProperty(parent, "prototype", {
  get: function() {
    if (this !== target) throw 1;
    log += "p";
    return selected;
  },
});
var arg = {
  toString: function() {
    log += "s";
    return "v";
  },
};
var first = Reflect.construct(String, [arg], target);
var custom = Object.getPrototypeOf(first) === selected;
selected = 7;
var second = Reflect.construct(String, [], target);
custom && log === "spp" && String.prototype.valueOf.call(first) === "v"
  && Object.getPrototypeOf(second) === String.prototype
  && second.valueOf() === ""
  && (new String(undefined)).valueOf() === "undefined"
  && (new String(132.25)).valueOf() === "132.25"
  && (new String(425n)).valueOf() === "425";
