var b = new ArrayBuffer(2, { maxByteLength: 4 }),
  a = new Uint8Array(b),
  t = new Int16Array(b),
  count = 0;
var v = {
  valueOf: function() {
    count++;
    b.resize(1);
    return 9;
  },
};
var ok = Reflect.set(a, "0", v, t);
b.resize(2);
ok && a[0] === 0 && count === 1 && !Reflect.set(a, 1, v, t) && count === 1;
