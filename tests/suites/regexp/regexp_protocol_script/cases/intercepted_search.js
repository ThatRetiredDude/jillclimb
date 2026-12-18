const token = {};
let log = "", index = -0, reject = false;
const parent = new Proxy(
  {},
  {
    get(t, key, receiver) {
      if (key !== "lastIndex" || receiver !== rx) throw 1;
      log += "R";
      return index;
    },
    set(t, key, value, receiver) {
      if (key !== "lastIndex" || receiver !== rx) throw 2;
      log += 1 / value < 0 ? "-" : "+";
      if (reject) return false;
      index = value;
      return true;
    },
  },
);
const hit = new Proxy(
  {},
  {
    get(t, key, receiver) {
      if (receiver !== hit || key !== "index") throw 3;
      log += "I";
      return token;
    },
  },
);
const rx = {
  __proto__: parent,
  exec(s) {
    log += "E";
    index = 1;
    return hit;
  },
};
Reflect.get = Reflect.set = function() {
  throw 4;
};
const search = RegExp.prototype[Symbol.search];
const first = search.call(rx, "ab");
reject = true;
let caught = false;
try {
  search.call(rx, "ab");
} catch (e) {
  caught = e instanceof TypeError;
}
first === token && 1 / index < 0 && caught && log === "R+ER-IR+";
