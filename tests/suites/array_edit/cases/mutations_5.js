let o = { length: 0 }, n = 0;
function arg(i) {
  return {
    valueOf() {
      n = 10 * n + i;
      return i;
    },
  };
}
Array.prototype.copyWithin.call(o, arg(1), arg(2), arg(3));
Array.prototype.fill.call(o, arg(9), arg(4), arg(5));
n === 12345;
