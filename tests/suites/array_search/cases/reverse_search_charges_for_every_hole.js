const a = new Array(2000000);
Object.defineProperty(a, "0", {
  get() {
    throw 2;
  },
});
try {
  a.lastIndexOf(7);
  false;
} catch (e) {
  e === 2;
}
