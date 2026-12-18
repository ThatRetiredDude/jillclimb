const a = new BigInt64Array(
  new BigInt64Array([-1n]).buffer.transferToImmutable(),
);
const inner = new Proxy(a, {});
let value = -1n;
const outer = new Proxy(inner, {
  get() {
    return value;
  },
  defineProperty() {
    return true;
  },
  getOwnPropertyDescriptor() {
    return { enumerable: true, value };
  },
});
const match = outer[0] === -1n && Object.keys(outer).length === 1
  && Reflect.defineProperty(outer, "0", { writable: false });
value = 18446744073709551615n;
function rejected(f) {
  try {
    f();
  } catch (e) {
    return e instanceof TypeError;
  }
}
match && rejected(() => outer[0]) && rejected(() => Object.keys(outer))
  && rejected(() => Reflect.defineProperty(outer, "0", { writable: true }));
