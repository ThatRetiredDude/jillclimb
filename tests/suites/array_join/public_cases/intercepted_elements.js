let log = "";
const e = {
  toString() {
    log += "e";
    data[2] = 3;
    return "a";
  },
};
const data = [e, , 0];
const p = new Proxy(data, {
  get(t, k, r) {
    if (r !== p) throw 1;
    log += k;
    return t[k];
  },
  has() {
    throw 2;
  },
});
Reflect.get = function() {
  throw 3;
};
const sep = {
  toString() {
    log += "b";
    data.length = 1;
    return "/";
  },
};
Array.prototype.join.call(p, sep) === "a//3" && log === "lengthb0e12";
