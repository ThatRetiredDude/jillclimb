let a = new Int32Array(new SharedArrayBuffer(4));
for (let i = 0; i < 127; ++i) {
  if (Atomics.add(a, 0, 1) !== i) throw i;
}
Atomics.load(a, 0);
