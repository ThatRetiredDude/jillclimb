let log = "";
let proto = {
  set 0(v) {
    if (this !== obj) throw 1;
    log += v;
    return false;
  },
  set length(v) {
    if (this !== obj) throw 2;
    log += v;
    return null;
  },
};
let obj = Object.create(proto);
let count = Array.prototype.push.call(obj, "x");
let proxy = new Proxy(obj, {
  set(t, k, v, r) {
    if (r !== proxy) throw 3;
    log += k;
    return 0;
  },
});
try {
  Array.prototype.push.call(proxy, "z");
  false;
} catch (e) {
  e instanceof TypeError && count === 1 && log === "x10";
}
