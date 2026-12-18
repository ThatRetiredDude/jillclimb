let seen = 0;
const attrs = {
  get type() {
    ++seen;
    return "json";
  },
};
const p = import("./a.json", { with: attrs });
if (seen !== 1) throw 1;
const q = import("./a.json", { with: { type: "text" } });
const r = import("./a.json", { with: { type: "json" } });
const bad = import("./a.json", { with: { other: "json" } }).then(
  () => {
    throw 2;
  },
  e => {
    if (!(e instanceof TypeError)) throw 3;
  },
);
Promise.all([p, q, r, bad]).then(([a, b, c]) => {
  if (a !== c || a === b || a.default !== 17 || b.default !== "17")
    throw 4;
  print("Test262:AsyncTestComplete");
});
