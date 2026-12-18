let view = new BigInt64Array([3n]);
let receiver = new Proxy(view, { defineProperty: Reflect.defineProperty });
let value = {
  valueOf() {
    throw view;
  },
};
try {
  Reflect.set({}, 0, value, receiver);
  false;
} catch (e) {
  e === view && view[0] === 3n;
}
