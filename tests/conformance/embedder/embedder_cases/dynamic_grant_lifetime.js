import("./dep.js").then(m => {
  if (m.value === 42) print("Test262:AsyncTestComplete");
  else print("Test262:AsyncTestFailure:wrong value");
});
