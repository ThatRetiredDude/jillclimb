let count = 0;
let entry = new Proxy(
  {},
  {
    get(t, k) {
      if (k === "0") return "x";
      count++;
      try {
        return count === 80 ? 1 : 1 + new Map([entry]).get("x");
      } catch (e) {
        return 0;
      }
    },
  },
);
try {
  new Map([entry]).get("x");
} catch (e) {
  0;
}
