const guest = new WebAssembly.Instance(
  new WebAssembly.Module(benchmarkBytes("guest")),
);
