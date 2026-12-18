function slice(remaining, end, size) {
  let source = new ArrayBuffer(6, { maxByteLength: 6 });
  let dest = new ArrayBuffer(size), bytes = new Uint8Array(dest);
  bytes.fill(42);
  source.constructor = {};
  source.constructor[Symbol.species] = function(n) {
    if (n !== end - 2) throw 5;
    source.resize(remaining);
    return dest;
  };
  let ok;
  try {
    ok = source.slice(2, end) === dest && size >= end - 2;
  } catch (e) {
    ok = e instanceof TypeError && size < end - 2;
  }
  return ok && source.byteLength === remaining && bytes.every(x => x === 42);
}
slice(1, 5, 4) && slice(2, 5, 3) && slice(6, 2, 1) && slice(0, 5, 2);
