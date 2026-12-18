const key = "x", raw = { x: 1 };
const proxy = new Proxy(raw, {
  defineProperty(t, k, d) {
    Reflect.defineProperty(t, k, d);
    return true;
  },
  getOwnPropertyDescriptor(t, k) {
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
});
if (
  !Reflect.defineProperty(proxy, key, { configurable: false, value: NaN })
  || !Reflect.defineProperty(proxy, key, { writable: false })
  || !Reflect.defineProperty(proxy, key, { value: NaN })
  || !Reflect.defineProperty(proxy, key, {})
) throw 1;
const d = Reflect.getOwnPropertyDescriptor(proxy, key);
const closed = Object.preventExtensions({ x: 1 });
const hiding = new Proxy(closed, { getOwnPropertyDescriptor() {} });
if (Reflect.getOwnPropertyDescriptor(hiding, "missing") !== undefined) throw 2;
let rejected = false;
try {
  Reflect.getOwnPropertyDescriptor(hiding, key);
} catch (e) {
  rejected = e instanceof TypeError && e.message.includes("non-extensible");
}
rejected && Number.isNaN(d.value) && !d.configurable && !d.writable
  && d.enumerable;
