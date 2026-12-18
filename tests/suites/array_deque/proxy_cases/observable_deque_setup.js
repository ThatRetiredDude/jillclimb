let trace = "", t = { 0: "a", length: 2 }, allowed = true;
let o = new Proxy(t, {
  get(t, k, r) {
    if (r !== o) throw 1;
    trace += "g" + k;
    return t[k];
  },
  has(t, k) {
    trace += "h" + k;
    return k in t;
  },
  set(t, k, v, r) {
    if (r !== o) throw 2;
    trace += "s" + k;
    t[k] = v;
    return allowed;
  },
  deleteProperty(t, k) {
    trace += "d" + k;
    return allowed && delete t[k];
  },
});
