let remaining = 240;
const p = new Proxy(
  {},
  {
    has(t, k) {
      return --remaining === 0 || (k in p);
    },
  },
);
try {
  ("key" in p) && remaining === 0;
} catch (e) {
  false;
}
