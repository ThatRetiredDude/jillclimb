Promise.resolve({
  then: eval.bind(null, "globalThis.read = () => import('dep')"),
});
