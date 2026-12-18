const b = new Benchmark();
b.buildStdlib();
b.run();
Object.keys(tests).length === 285;
