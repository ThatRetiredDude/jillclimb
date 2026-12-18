let t = {
    get x() {
      throw 1;
    },
  },
  p = new Proxy(t, {});
Object.defineProperty(Object.prototype, "writable", {
  configurable: true,
  get() {
    throw 2;
  },
});
let frozen = Object.freeze(p) === p && Object.isFrozen(t);
Reflect.deleteProperty(Object.prototype, "writable") && frozen;
