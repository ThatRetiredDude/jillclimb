var a = new Int8Array(4);
Atomics.store(a, 2, 511.7) === 511
  && Atomics.compareExchange(a, 2, 255, 7) === -1
  && Atomics.exchange(a, 2, 32) === 7 && Atomics.xor(a, 2, 45) === 32
  && Atomics.and(a, 2, 7) === 13 && Atomics.or(a, 2, 128) === 5
  && Atomics.sub(a, 2, 5) === -123 && Atomics.load(a, 2) === -128;
