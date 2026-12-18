var sep = {
    toString: function() {
      throw 17;
    },
  },
  n = 0;
try {
  Uint8Array.prototype.join.call([], sep);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  new Int32Array(0).join(sep);
} catch (e) {
  if (e === 17) n++;
}
n === 2;
