var a = new Uint8Array(1), b = {};
var v = {
  valueOf: function() {
    throw 1;
  },
};
Reflect.set(a, 0, v, b) && b[0] === v && a[0] === 0 && Reflect.set(a, 7, v, b)
  && !Object.hasOwn(b, 7);
