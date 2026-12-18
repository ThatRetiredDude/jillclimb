let remaining = 48;
const opts = new Proxy(
  {},
  {
    has() {
      return true;
    },
    get() {
      return --remaining ? Error("n", opts).cause : "last";
    },
  },
);
try {
  Error("n", opts).cause === "last";
} catch (e) {
  false;
}
