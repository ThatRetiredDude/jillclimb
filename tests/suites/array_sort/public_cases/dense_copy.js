let trace = "";
const p = new Proxy([5, , 9], {
  has() {
    throw 1;
  },
  set() {
    throw 2;
  },
  get(t, k, r) {
    if (r !== p) throw 3;
    trace += k;
    if (k === "0") t[2] = 1;
    return t[k];
  },
});
const a = Array.prototype.toSorted.call(p);
trace === "length012" && a[0] === 1 && a[1] === 5 && a[2] === undefined
  && (2 in a);
