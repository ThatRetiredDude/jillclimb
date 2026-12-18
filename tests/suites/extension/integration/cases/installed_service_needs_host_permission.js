const proxy = new Proxy(read, {
  getPrototypeOf() {
    return null;
  },
});
const saved = Function.prototype.bind.call(proxy, null, 42);
if (Object.getPrototypeOf(saved) !== null) throw 0;
delete globalThis.read;
try {
  saved();
} catch (e) {
  1;
}
