var v = new Int32Array(block, 0, 1);
v[0] = 0;
Atomics.waitAsync(v, 0, 0);
joinBlock(null, block);
