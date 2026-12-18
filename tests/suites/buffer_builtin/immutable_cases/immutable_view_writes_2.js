var b = new ArrayBuffer(8).transferToImmutable(),
  a = new Int32Array(b),
  z = new BigInt64Array(b);
var bad = {
    valueOf: function() {
      throw 7;
    },
  },
  n = 0;
var methods = [
  Atomics.store,
  Atomics.add,
  Atomics.sub,
  Atomics.and,
  Atomics.or,
  Atomics.xor,
  Atomics.exchange,
  Atomics.compareExchange,
];
for (var i = 0; i < methods.length; i++) {
  var method = methods[i];
  try {
    method(a, bad, bad, bad);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
  try {
    method(z, bad, bad, bad);
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
n === 16 && Atomics.load(a, 0) === 0 && Atomics.load(z, 0) === 0n
  && Atomics.notify(a, 0) === 0;
