const p = Promise.resolve();
const reason = {};
Object.defineProperty(p, "constructor", {
  get() {
    throw reason;
  },
});
try {
  await p;
} catch (error) {
  globalThis.caught = error === reason;
}
