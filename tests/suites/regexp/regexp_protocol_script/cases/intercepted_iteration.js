let log = "", index = 99, reject = false;
const hit = new Proxy(
  {},
  {
    get(t, k) {
      if (k !== "0") throw 1;
      log += "W";
      return "";
    },
  },
);
const matcher = {
  __proto__: new Proxy(
    {},
    {
      get(t, k, r) {
        if (r !== matcher || k !== "lastIndex") throw 2;
        log += "L";
        return index;
      },
      set(t, k, v, r) {
        if (r !== matcher || k !== "lastIndex") throw 3;
        log += "S" + v;
        if (reject) return false;
        index = v;
        return true;
      },
    },
  ),
  exec(s) {
    log += "E";
    return hit;
  },
};
function make(obj, flags) {
  if (obj !== rx || flags !== "vg") throw 4;
  log += "M";
  return matcher;
}
const ctor = new Proxy(
  {},
  {
    get(t, key, r) {
      if (key !== Symbol.species || r !== ctor) throw 5;
      log += "P";
      return make;
    },
  },
);
const rx = {
  __proto__: new Proxy(
    {},
    {
      get(t, key, r) {
        if (key !== "constructor" || r !== rx) throw 6;
        log += "C";
        return ctor;
      },
    },
  ),
  lastIndex: 0,
  get flags() {
    log += "F";
    return "vg";
  },
};
Reflect.get = Reflect.set = function() {
  throw 7;
};
const all = RegExp.prototype[Symbol.matchAll];
const iter = all.call(rx, "🐛");
const result = iter.next();
reject = true;
let caught = false;
try {
  all.call(rx, "🐛");
} catch (e) {
  caught = e instanceof TypeError;
}
!result.done && result.value === hit && caught && index === 2
  && log === "CPFMS0EWLS2CPFMS0";
