function probe(C) {
  let seed = 37;
  const big = C === BigInt64Array || C === BigUint64Array;
  for (let k = 0; k < 16; ++k) {
    seed = (seed * 41 + 29) % 1009;
    const n = seed % 6 + 1;
    const shrink = seed % n;
    const u = C.BYTES_PER_ELEMENT;
    const buf = new ArrayBuffer((1 + n) * u, { maxByteLength: (3 + n) * u });
    const fixed = (k & 1) !== 0;
    const generic = (k & 2) !== 0;
    const restore = (k & 4) !== 0;
    const v = fixed ? new C(buf, u, n) : new C(buf, u);
    for (let i = 0; i < n; ++i) v[i] = big ? BigInt(i + 1) : i + 1;
    let reads = 0;
    Object.defineProperty(v, "length", {
      get() {
        ++reads;
        return n + 1;
      },
    });
    const sep = {
      toString() {
        buf.resize((shrink + 1) * u);
        if (restore) buf.resize((1 + n) * u);
        return "|";
      },
    };
    const value = generic ? Array.prototype.join.call(v, sep) : v.join(sep);
    let expected = "";
    for (let i = 0; i < n; ++i) {
      if (i) expected += "|";
      if (i < shrink && (restore || !fixed)) expected += i + 1;
      if (i >= shrink && restore) expected += "0";
    }
    if (generic) expected += "|";
    if (value !== expected || reads !== (generic ? 1 : 0)) return false;
  }
  return true;
}
