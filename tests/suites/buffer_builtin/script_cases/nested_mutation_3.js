var b = new SharedArrayBuffer(1, { maxByteLength: 5 }), n = 0;
try {
  b.grow({
    valueOf: function() {
      b.grow(4);
      return 2;
    },
  });
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  ArrayBuffer.prototype.transfer.call(b, {
    valueOf: function() {
      throw 8;
    },
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2 && b.byteLength === 4;
