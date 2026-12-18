const source = [1, 0], dest = new Uint8Array(2);
source.constructor = {
  [Symbol.species]: function() {
    return dest;
  },
};
const out = source.map(x => ({
  valueOf() {
    source[1] = 7;
    return x + 256;
  },
}));
out === dest && Array.prototype.every.call(dest, x => x > 0)
  && Array.prototype.some.call(dest, x => x === 7)
  && Array.prototype.reduce.call(dest, (a, b) => a + b) === 8;
