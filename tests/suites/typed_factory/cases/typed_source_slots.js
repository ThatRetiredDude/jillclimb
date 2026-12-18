let bits = new Uint32Array([0x7f800003]), src = new Float32Array(bits.buffer);
Object.defineProperty(src, Symbol.iterator, {
  get() {
    throw 5;
  },
});
Object.defineProperty(src, "length", {
  get() {
    throw 6;
  },
});
Object.defineProperty(src, "constructor", {
  get() {
    throw 7;
  },
});
let copy = new Float32Array(src), caught;
try {
  Float32Array.from(src);
} catch (e) {
  caught = e;
}
bits[0] = 0;
new Uint32Array(copy.buffer)[0] === 0x7f800003 && caught === 5;
