var a = new Uint8Array([3]), count = 0;
var r = new Proxy(a, {});
var v = {
  valueOf() {
    count++;
    return 258;
  },
};
Reflect.getOwnPropertyDescriptor = Reflect.defineProperty = function() {
  throw 8;
};
Reflect.set(a, 0, v, r) && count === 1 && a[0] === 2;
