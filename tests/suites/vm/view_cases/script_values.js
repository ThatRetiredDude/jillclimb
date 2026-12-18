var b = new SharedArrayBuffer(8);
var d = new DataView(b);
d.setBigInt64(0, 18446744073709551618n, true);
new BigUint64Array(b).at(0) === 2n;
