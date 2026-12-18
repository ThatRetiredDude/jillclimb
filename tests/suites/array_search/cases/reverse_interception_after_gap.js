const a = new Array(1000000), marker = {};
let trace = "";
const p = new Proxy(
  {},
  {
    has(t, k) {
      trace += k;
      if (k === "1") throw marker;
      return false;
    },
  },
);
Object.defineProperty(a, "3", {
  get() {
    trace += "g";
    Object.setPrototypeOf(a, p);
    return 0;
  },
});
try {
  a.lastIndexOf(1);
  false;
} catch (e) {
  e === marker && trace === "g21";
}
