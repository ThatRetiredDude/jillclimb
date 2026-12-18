function resize(value) {
  const b = new ArrayBuffer(1, { maxByteLength: 1048576 });
  const view = new Uint8Array(b);
  view[0] = value;
  for (let i = 0; i < 13; i++) {
    b.resize(1048576);
    b.resize(1);
  }
  return view[0];
}
var first = resize(1);
