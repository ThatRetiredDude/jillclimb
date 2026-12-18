let log = "";
const marker = {};
const value = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== value || k !== Symbol.toPrimitive) throw 1;
      log += "G";
      return function(h) {
        if (this !== value) throw 2;
        log += h;
        RegExp.$_ = 41;
        throw marker;
      };
    },
  },
);
try {
  RegExp.input = value;
} catch (e) {
  if (e === marker) log += "T";
}
try {
  RegExp.$_ = Symbol();
} catch (e) {
  if (e instanceof TypeError) log += "S";
}
const saved = RegExp.input;
RegExp.$_ = {
  toString() {
    RegExp.input = false;
    return 42;
  },
};
saved === "41" && RegExp.input === "42" && RegExp.$_ === "42"
  && log === "GstringTS";
