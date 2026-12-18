const tail = new Uint8Array(block, 1);
await 0;
try {
  if (Atomics.add(tail, 0, 2) !== 255) throw 1;
} catch (error) {
  throw 2;
}
