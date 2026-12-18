var a = new BigInt64Array([1n, 2n]);
var i = {
  valueOf: function() {
    a.buffer.transfer();
    return 1;
  },
};
a.lastIndexOf(undefined, i) === -1;
