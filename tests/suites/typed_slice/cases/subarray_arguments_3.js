var a = new Uint8Array(2), b = a.buffer, o = {};
a.constructor = o;
o[Symbol.species] = function(buffer, offset, n) {
  if (buffer !== b || offset !== 1 || n !== 1) throw n;
  return new Uint8Array(0);
};
a.subarray({
  valueOf: function() {
    b.transfer();
    return 1;
  },
}).length === 0;
