var b = new ArrayBuffer(6, { maxByteLength: 9 }), n = 0;
var end = {
  valueOf: function() {
    b.resize(1);
    return 4;
  },
};
try {
  b.sliceToImmutable(5, end);
} catch (e) {
  if (e instanceof RangeError) n++;
}
b.resize(6);
try {
  b.sliceToImmutable(0, end);
} catch (e) {
  if (e instanceof RangeError) n++;
}
b.resize(6);
var ok = b.sliceToImmutable(5, {
  valueOf: function() {
    b.resize(1);
    return 1;
  },
});
n === 2 && ok.immutable && ok.byteLength === 0 && !b.detached;
