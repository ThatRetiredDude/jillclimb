var bits = new Uint32Array(a, 4, 2), floats = new Float32Array(b, 4, 2);
bits[0] = 0x7fa00007;
var out = new Float32Array(c, 0, 2);
out.set(floats);
var priv = new Float32Array(floats), cut = floats.slice(0, 1);
new Uint32Array(c)[0] === 0x7fa00007
  && new Uint32Array(priv.buffer)[0] === 0x7fa00007
  && new Uint32Array(cut.buffer)[0] === 0x7fa00007;
