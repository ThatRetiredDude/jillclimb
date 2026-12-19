const wide = new WebAssembly.Memory({ address: "i64", initial: 0n });
const original = wide.buffer;
for (const delta of [4294967296n, 9007199254740991n]) {
  try {
    wide.grow(delta);
    throw 1;
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  if (wide.buffer !== original || original.detached) throw 2;
}
wide.grow(1n) === 0n && original.detached && wide.buffer.byteLength === 65536;
