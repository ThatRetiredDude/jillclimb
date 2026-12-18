var log = "";
function Target() {}
var C = Target.bind(null);
var proto = Object.create(Intl.DateTimeFormat.prototype);
Object.defineProperty(C, "prototype", {
  get: function() {
    if (this !== C) throw 1;
    log += "p";
    return proto;
  },
});
var locales = {
  get length() {
    log += "l";
    return 1;
  },
  0: "en-u-hc-h23",
};
var opts = {
  get timeZone() {
    log += "z";
    return {
      toString() {
        log += "s";
        return "US/Eastern";
      },
    };
  },
  get hour() {
    log += "h";
    return "numeric";
  },
  minute: "numeric",
};
var fmt = Reflect.construct(Intl.DateTimeFormat, [locales, opts], C);
var display = fmt.format;
var v = {};
v[Symbol.toPrimitive] = function(hint) {
  log += hint;
  Object.setPrototypeOf(fmt, null);
  return 0;
};
var selected = Object.getPrototypeOf(fmt) === proto
  && fmt.resolvedOptions().timeZone === "US/Eastern";
selected && display(v) === "19:00" && log === "plzshnumber"
  && Object.getPrototypeOf(fmt) === null && display(new Date(0)) === "19:00";
