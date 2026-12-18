let trace = "", t = { 0: "a", length: 2 };
let o = new Proxy(t, {
  has(t, k) {
    trace += "h" + k;
    return k in t;
  },
  get(t, k, r) {
    if (r !== o) throw 1;
    trace += "g" + k;
    return t[k];
  },
  set(t, k, v, r) {
    if (r !== o) throw 2;
    trace += "s" + k;
    t[k] = v;
    return true;
  },
  deleteProperty(t, k) {
    trace += "d" + k;
    return delete t[k];
  },
});
