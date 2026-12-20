const b = new Benchmark();
b.runIteration(0);
b.buffer[0] === 0x088b985b && b.buffer[98721] === 0x067d7e7d
  && b.buffer[359999] === 0x047a759f;
