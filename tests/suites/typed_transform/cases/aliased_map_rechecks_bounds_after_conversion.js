var a = new BigInt64Array(1), o = {}, calls = 0;
a.constructor = o;
o[Symbol.species] = Uint8Array;
try {
  a.map(() => {
    calls++;
    return 1;
  });
  false;
} catch (e) {
  e instanceof TypeError && calls === 0;
}
