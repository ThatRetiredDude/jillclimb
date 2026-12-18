let n = 0;
try {
  [].with(0, 7);
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  [1].with(Infinity, 7);
} catch (e) {
  if (e instanceof RangeError) n++;
}
try {
  Array.prototype.toReversed.call({
    length: 4294967296,
    get 0() {
      throw 9;
    },
  });
} catch (e) {
  if (e instanceof RangeError) n++;
}
n === 3 && [1].with()[0] === undefined && [].toReversed().length === 0;
