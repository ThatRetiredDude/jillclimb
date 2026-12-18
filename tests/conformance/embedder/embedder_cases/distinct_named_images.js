Promise.all([import("./a.js"), import("./b.js"), import("./a.js")]).then(
  ([a, b, c]) => {
    if (a !== b && a === c && a.x !== b.x) print("Test262:AsyncTestComplete");
  },
);
