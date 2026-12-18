var b = new ArrayBuffer(2, { maxByteLength: 8 });
var a = new Int8Array(b);
a[1] = 7;
var from = {
  valueOf: function() {
    b.resize(8);
    a[4] = 5;
    return -1;
  },
};
a.indexOf(7, from) === 1 && a[4] === 5;
