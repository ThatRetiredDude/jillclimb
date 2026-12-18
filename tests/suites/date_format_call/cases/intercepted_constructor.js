var trace = "", custom = Object.create(Intl.DateTimeFormat.prototype);
var locales = {
  get length() {
    trace += "l";
    return 0;
  },
};
var options = {
  get year() {
    trace += "y";
    return "numeric";
  },
};
function target() {}
function make(result, revoke) {
  var pair = Proxy.revocable(target, {
    get(t, key, receiver) {
      if (t !== target || key !== "prototype" || receiver !== pair.proxy)
        throw 1;
      trace += "p";
      if (revoke) pair.revoke();
      if (result === options) throw options;
      return result;
    },
  });
  return Reflect.construct(Intl.DateTimeFormat, [locales, options], pair.proxy);
}
Reflect.get = function() {
  throw 2;
};
var first = make(custom, true), second = make(17, false), rejected, thrown;
try {
  make(17, true);
} catch (err) {
  rejected = err;
}
try {
  make(options, true);
} catch (err) {
  thrown = err;
}
rejected instanceof TypeError && thrown === options && trace === "plyplypp"
  && Object.getPrototypeOf(first) === custom && first.format(0) === "1970"
  && Object.getPrototypeOf(second) === Intl.DateTimeFormat.prototype;
