let trace = "", entry;
let key = {
  toString() {
    trace += "k";
    return "__proto__";
  },
};
let parent = new Proxy(
  {},
  {
    get(t, p, r) {
      if (r !== entry) throw "receiver";
      trace += p;
      if (p === "0") {
        t.changed = 7;
        return key;
      }
      return t.changed;
    },
  },
);
entry = Object.create(parent);
Reflect.get = null;
let o = Object.fromEntries([entry]);
let m = new Map([entry]), w = new WeakMap([entry]);
trace === "01k0101" && Object.getPrototypeOf(o) === Object.prototype
  && o.__proto__ === 7 && m.get(key) === 7 && w.get(key) === 7;
