const attach = joinBlock, tail = new Uint8Array(block, 1);
await 0;
try {
  if (attach(null, block) !== block) throw 1;
  if (Atomics.add(tail, 7, 1) !== 255) throw 2;
} catch (error) {
  throw 3;
}
