// The module byte buffer died at collection. Reusing a slot must not
// let a fresh buffer take the native writes meant for primary.
const fresh = new ArrayBuffer(PAGE);
const errors = [
  probe(OUT, m, fresh, PAGE) !== REJECT,
  probe(OUT, m, other, PAGE) !== REJECT,
  probe(IN, m, other, PAGE) !== REJECT,
  probe(OUT, n, primary, PAGE) !== REJECT,
  probe(IN, m, primary, PAGE) !== REJECT,
  probe(OUT, m, primary, PAGE) !== 0 || new Uint8Array(primary)[0] !== 42,
  probe(OUT, n, other, PAGE) !== 0,
];
new Uint8Array(primary)[1] = 11;
errors.push(probe(OUT, m, primary, PAGE) !== REJECT);
errors.push(probe(IN, m, primary, PAGE) !== 0);
probe(GROW, m, 0);
errors.push(probe(IN, m, primary, PAGE) !== REJECT);
errors.push(probe(OUT, m, primary, PAGE) !== REJECT);
probe(DETACH, primary, m);
const next = new ArrayBuffer(PAGE);
errors.push(probe(OUT, m, next, PAGE) !== 0 || new Uint8Array(next)[1] !== 11);
// Bulk replacement of the local allocation preserves ownership.
new Uint8Array(next).set(new Uint8Array([12, 13]), 0);
errors.push(probe(IN, m, next, PAGE) !== 0);
errors.push(probe(OUT, m, next, PAGE) !== 0 || new Uint8Array(next)[0] !== 12);
errors.reduce((mask, failed, bit) => mask | (failed << bit), 0);
