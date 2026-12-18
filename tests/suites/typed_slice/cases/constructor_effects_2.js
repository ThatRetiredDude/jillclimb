var a = new BigInt64Array([1n, -1n]), owner = {};
a.constructor = owner;
owner[Symbol.species] = BigUint64Array;
var r = a.slice(-1);
r[0] === 18446744073709551615n;
