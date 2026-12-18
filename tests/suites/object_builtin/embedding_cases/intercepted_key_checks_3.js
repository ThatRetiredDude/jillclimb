let t = {},
  count = 0,
  k = Symbol(),
  trap = {
    ownKeys() {
      return [k, k];
    },
  };
let p = new Proxy(t, trap);
try {
  Object.keys(p);
} catch (e) {
  if (e instanceof TypeError) count++;
}
Object.defineProperty(t, "hidden", { value: 7 });
trap.ownKeys = function() {
  return [];
};
try {
  Object.getOwnPropertySymbols(p);
} catch (e) {
  if (e instanceof TypeError) count++;
}
trap.ownKeys = function() {
  return ["hidden", "extra"];
};
Object.preventExtensions(t);
try {
  Object.values(p);
} catch (e) {
  if (e instanceof TypeError) count++;
}
count === 3;
