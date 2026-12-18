var raw = new Uint32Array([0x80000000, 0x7fa00007]);
var a = new Float32Array(raw.buffer.sliceToImmutable());
Reflect.defineProperty(a, 0, { value: -0 })
  && !Reflect.defineProperty(a, 0, { value: 0 })
  && Reflect.defineProperty(a, 1, { value: NaN })
  && new Uint32Array(a.buffer)[1] === 0x7fa00007;
