var a = new Int16Array([1]), r;
try {
  a.with(0, {
    valueOf: function() {
      a.buffer.transfer();
      return 2;
    },
  });
} catch (e) {
  r = e;
}
r instanceof RangeError;
