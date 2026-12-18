const prefix = new Uint8Array(x.s.buffer), old = x.b.buffer;
try {
  x.grow();
} catch (e) {
  if (!(e instanceof RangeError)) throw e;
}
const detached = old.detached, byte = prefix[0];
prefix[0] = 7;
detached && byte === 42 && x.read() === 7 && x.notify() === 0;
