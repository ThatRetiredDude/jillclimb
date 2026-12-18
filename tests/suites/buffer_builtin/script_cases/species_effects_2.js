var b = new ArrayBuffer(1), n = 0;
b.constructor = {};
b.constructor[Symbol.species] = function() {
  throw 38;
};
try {
  b.slice({
    valueOf: function() {
      b.transfer();
      return 0;
    },
  });
} catch (e) {
  n = e;
}
n === 38;
