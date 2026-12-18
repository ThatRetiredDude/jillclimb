var b = new ArrayBuffer(1, { maxByteLength: 2 });
var a = new Uint8Array(b);
var v = {
  valueOf: function() {
    b.resize(2);
    return 7;
  },
};
(a[1] = v) === v && a[1] === 7;
