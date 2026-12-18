let a = {};
Object.defineProperty(globalThis, "tmp", {
  get: function() {
    throw a;
  },
});
try {
  typeof tmp;
  false;
} catch (e) {
  e === a;
}
