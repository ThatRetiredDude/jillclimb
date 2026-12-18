var a = new Uint8Array(new Uint8Array([5]).buffer.transferToImmutable());
var p = new Proxy(a, {
    has() {
      return false;
    },
    get() {
      return 9;
    },
    set() {
      return true;
    },
    getOwnPropertyDescriptor() {
      return undefined;
    },
    defineProperty() {
      return true;
    },
  }),
  n = 0;
function err(f) {
  try {
    f();
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
err(() => Reflect.has(p, 0));
err(() => Reflect.get(p, 0));
err(() => Reflect.set(p, 0, 10));
err(() => Reflect.getOwnPropertyDescriptor(p, 0));
err(() => Reflect.defineProperty(p, 0, { value: 42 }));
n === 5 && Reflect.set(p, 0, 5) && a[0] === 5;
