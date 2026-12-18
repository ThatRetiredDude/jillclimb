let count = 0;
const t = {};
Object.defineProperty(t, "hour", {
  value: 1,
  writable: false,
  configurable: false,
});
const p = new Proxy(t, {
  get() {
    count++;
    return 2;
  },
});
try {
  Temporal.PlainTime.from(p);
  false;
} catch (e) {
  count === 1 && e instanceof TypeError;
}
