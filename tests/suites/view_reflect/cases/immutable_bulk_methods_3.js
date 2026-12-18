var b = new Int8Array([2, 5]).buffer.sliceToImmutable(), a = new Int8Array(b);
var r = a.map(v => v + 1), f = a.filter(v => v > 2), x = new Int16Array(2);
x.set(a);
r[1] === 6 && f[0] === 5 && x[0] === 2 && !r.buffer.immutable
  && !f.buffer.immutable;
