var b = new ArrayBuffer(1, { maxByteLength: 2 }),
  a = new Uint8Array(b),
  obj = {};
var r = new Proxy(obj, {
  getOwnPropertyDescriptor() {
    b.resize(0);
    return undefined;
  },
});
Reflect.set(a, 0, 9, r) && obj[0] === 9 && a[0] === undefined;
