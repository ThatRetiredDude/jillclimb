let b = new ArrayBuffer(12), words = new Uint32Array(b);
let a = new Float32Array(b), src = new Float32Array(b, 0, 2);
Object.defineProperty(src, "length", {
  get: function() {
    throw 1;
  },
});
words[0] = 0x7f800001;
words[1] = 0xffc00042;
a.set(src, {
  valueOf() {
    return 1;
  },
});
let type = false, range = false;
try {
  a.set(new BigInt64Array(0));
} catch (e) {
  type = e instanceof TypeError;
}
try {
  a.set(new BigInt64Array(4));
} catch (e) {
  range = e instanceof RangeError;
}
type && range && words[1] === 0x7f800001 && words[2] === 0xffc00042;
