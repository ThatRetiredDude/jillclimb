var b = new ArrayBuffer(2, { maxByteLength: 2 });
var a = new Uint8Array(b);
var ok = Reflect.defineProperty(a, 1, {
  value: {
    valueOf: function() {
      b.resize(0);
      return 7;
    },
  },
});
b.resize(2);
ok && a[1] === 0;
