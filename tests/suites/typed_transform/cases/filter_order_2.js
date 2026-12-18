var a = new BigInt64Array([7n, -1n]), o = {};
a.constructor = o;
o[Symbol.species] = BigUint64Array;
var b = a.filter(x => x < 0n);
b.length === 1 && b[0] === 18446744073709551615n;
