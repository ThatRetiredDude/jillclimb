let other = child(), key = 18446744073709551615n;
let unsigned = new other.BigUint64Array(1);
let signed = new BigInt64Array(unsigned.buffer);
let values = new Map([[key, unsigned]]), calls = 0;
signed[0] = -1n;
function update(k) {
  return delta => {
    values.get(k)[0] += delta;
    calls++;
  };
}
Promise.resolve(2n).then(update(key));
calls === 0 && unsigned[0] === key;
