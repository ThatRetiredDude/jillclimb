var b = new SharedArrayBuffer(8);
var s = new BigInt64Array(b), u = new BigUint64Array(b);
var wide = Atomics.store(s, 0, "36893488147419103231");
var low = Atomics.load(s, 0), old = Atomics.add(u, 0, 1n);
wide === 36893488147419103231n && low === -1n && old === 18446744073709551615n
  && Atomics.load(s, 0) === 0n;
