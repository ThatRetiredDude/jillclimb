const child = $262.createRealm();
child.global.load = () => import("./dep.js");
Promise.all([child.evalScript("load()"), import("./dep.js")]).then(pair => {
  if (pair[0] === pair[1] && pair[0].owner === $262)
    print("Test262:AsyncTestComplete");
  else print("Test262:AsyncTestFailure:wrong owner");
});
