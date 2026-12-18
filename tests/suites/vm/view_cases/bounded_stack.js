var b = new ArrayBuffer(16);
var d = new DataView(b);
d.setBigInt64(8, "-18446744073709551617", true);
var c = new BigUint64Array(new BigUint64Array(b));
c.at(-1) === 18446744073709551615n;
