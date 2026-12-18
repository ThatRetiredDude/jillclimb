let log = "", index = -1;
const captures = new Proxy(
  {},
  {
    get(t, key, r) {
      if (r !== captures) throw 1;
      log += key;
      if (key === "length") return 3;
      if (key === "1") return "cap";
      throw 2;
    },
  },
);
const matcher = Object.create(new Proxy(
  {},
  {
    set(t, key, value, r) {
      if (r !== matcher || key !== "lastIndex") throw 3;
      log += value;
      index = value;
      return true;
    },
    get(t, key, r) {
      if (r !== matcher) throw 4;
      if (key === "exec") {
        log += "X";
        return exec;
      }
      if (key === "lastIndex") {
        log += "E";
        return index;
      }
      throw 5;
    },
  },
));
function exec(s) {
  if (this !== matcher || s !== "🐛x") throw 6;
  if (index === 0) return null;
  index = 3;
  return captures;
}
function make(pattern, flags) {
  if (pattern !== re) throw 7;
  log += flags;
  return matcher;
}
const ctor = new Proxy(
  {},
  {
    get(t, key, r) {
      if (r !== ctor || key !== Symbol.species) throw 8;
      log += "S";
      return make;
    },
  },
);
const re = new Proxy(
  {},
  {
    get(t, key, r) {
      if (r !== re) throw 9;
      if (key === "constructor") {
        log += "C";
        return ctor;
      }
      if (key === "flags") {
        log += "F";
        return "u";
      }
      throw 10;
    },
  },
);
const limit = {
  valueOf() {
    log += "L";
    return 2;
  },
};
Reflect.get = Reflect.set = function() {
  throw 11;
};
const out = RegExp.prototype[Symbol.split].call(re, "🐛x", limit);
log === "CSFuyL0X2XElength1"
  && out.length === 2 && out[0] === "🐛" && out[1] === "cap";
