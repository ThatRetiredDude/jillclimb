const b = new ArrayBuffer(1, { maxByteLength: 1048576 });
const view = new Uint8Array(b);
for (let i = 0; i < 50; i++) {
  b.resize(1048576);
  view[0]++;
  b.resize(1);
}
view[0];
