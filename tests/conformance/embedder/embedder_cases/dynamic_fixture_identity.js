globalThis.count = 0;
Promise.all([import("./a.js"), import("./\u0061.js")]).then(pair => {
  if (pair[0] !== pair[1] || count !== 1) throw new Error();
  return import("./a.js").then(third => {
    pair[0].advance();
    if (third === pair[0] && third.value === 42 && count === 1)
      print("Test262:AsyncTestComplete");
  });
});
