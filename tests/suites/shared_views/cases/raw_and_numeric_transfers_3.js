var s = new BigInt64Array(a, 0, 3), u = new BigUint64Array(c, 0, 3);
s.fill(-1n);
s[0] = -3n;
s[2] = 2n;
u.set(s);
u.sort();
var copy = new BigInt64Array(u);
u[0] === 2n && copy[1] === -3n && copy[2] === -1n;
