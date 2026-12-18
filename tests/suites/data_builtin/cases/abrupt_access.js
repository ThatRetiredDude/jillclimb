var d = new DataView(new ArrayBuffer(8)),
  n = 0,
  bad = {
    valueOf: function() {
      throw 3;
    },
  };
try {
  d.setInt8.call({}, bad, bad);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  d.setInt8(-1, bad);
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  d.setInt8(8, bad);
} catch (e) {
  if (e === 3) n++;
}
try {
  d.setBigInt64({
    valueOf: function() {
      d.buffer.transfer();
      return 0;
    },
  }, "x");
} catch (e) {
  if (e instanceof SyntaxError) n++;
}
try {
  d.getInt32(bad);
} catch (e) {
  if (e === 3) n++;
}
n === 5 && d.byteLength === 0 && d.byteOffset === 0;
