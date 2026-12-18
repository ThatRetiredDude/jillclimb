let trace = "";
const p = new Proxy(
  { length: 1, 0: 5 },
  {
    has() {
      trace += "h";
      return true;
    },
    get(t, k) {
      trace += k;
      return t[k];
    },
    set(t, k, v) {
      trace += "s" + k + v;
      return true;
    },
  },
);
Array.prototype.sort.call(p, () => {
  throw 1;
});
trace === "lengthh0s05";
