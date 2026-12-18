import("./missing.js").catch(e => {
  print("Test262:AsyncTestComplete");
  if (!(e instanceof SyntaxError)) throw 42;
});
