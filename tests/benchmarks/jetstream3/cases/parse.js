const b = new Benchmark();
b.runIteration();
b.result.length === 846
  && b.result[0].method === "Inspector.enable"
  && b.result[400].method === "DOM.childNodeInserted"
  && b.result[845].id === 68;
