var a = new Float32Array([1.5, 2.25]);
a.at({
  valueOf: function() {
    a[1] = 9;
    return -1;
  },
}) === 9 && a.at({
  valueOf: function() {
    a.buffer.transfer();
    return 0;
  },
}) === undefined;
