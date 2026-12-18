let done = false;
import("./missing-1_2.js").then(
  () => {
    throw new Error();
  },
  e => {
    if (!done || !(e instanceof TypeError)) throw new Error();
    return import("./dep.js");
  },
).then(m => {
  if (m.value !== 23) throw new Error();
  print("Test262:AsyncTestComplete");
});
done = true;
