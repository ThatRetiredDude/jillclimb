var pending = (() => {
  const gate = Promise.withResolvers();
  const state = { gate, trace: "" };
  async function* stream() {
    yield await gate.promise;
  }
  state.iterator = stream();
  state.iterator.next().then(result => {
    if (!result.done && result.value === state) state.trace += "n";
  });
  state.iterator.return(state).then(result => {
    if (result.done && result.value === state) state.trace += "r";
  });
  return new WebAssembly.Global({ value: "externref" }, state);
})();
for (let i = 0; i < 4096; i++) ({ i });
