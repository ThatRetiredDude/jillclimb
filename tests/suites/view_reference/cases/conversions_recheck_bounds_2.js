var b = new ArrayBuffer(2, { maxByteLength: 2 });
var a = new Uint8Array(b);
var k = {
  toString: function() {
    b.resize(1);
    return "1";
  },
};
a[k] = 11;
b.resize(2);
a[1] === 0;
