const buffer = new ArrayBuffer(16);
const signed = new BigInt64Array(buffer), alias = signed;
const unsigned = new BigUint64Array(buffer), bytes = new DataView(buffer);
const wide = 0x1_8000_0000_0000_0001n;
signed[0] = -1n;
const before = signed[0];
Promise.resolve(wide).then(function(x) {
  bytes.setBigUint64(0, x, true);
  alias[1] = before;
});
