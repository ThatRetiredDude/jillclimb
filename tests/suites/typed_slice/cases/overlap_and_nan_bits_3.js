var bits = new Uint32Array([0x7fa00007]);
var r = new Float32Array(bits.buffer).slice();
new Uint32Array(r.buffer)[0] === 0x7fa00007;
