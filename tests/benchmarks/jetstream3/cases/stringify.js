const b = new Benchmark();
b.runIteration();
b.result.length === 7333850
  && b.result.startsWith("[{\"id\":1,\"method\":\"Inspector.enable\"}")
  && b.result.endsWith("{\"result\":{},\"id\":68}]");
