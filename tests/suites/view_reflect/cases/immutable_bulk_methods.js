var b = new Uint16Array([8, 6]).buffer.transferToImmutable(),
  a = new Uint16Array(b);
var v = {
    valueOf() {
      throw 1;
    },
  },
  n = 0;
function bad(f) {
  try {
    f();
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
bad(() => a.set([], v));
bad(() => a.copyWithin(v, 0));
bad(() => a.fill(v));
bad(() => a.reverse());
bad(() =>
  a.sort(function() {
    throw 2;
  })
);
bad(() => a.subarray(2).reverse());
var t = a.slice(), r = a.toReversed(), s = a.toSorted(), w = a.with(0, 4);
t[0] = 11;
n === 6 && a[0] === 8 && a.subarray(1).buffer === b && t[0] === 11 && r[0] === 6
  && s[1] === 8 && w[0] === 4;
