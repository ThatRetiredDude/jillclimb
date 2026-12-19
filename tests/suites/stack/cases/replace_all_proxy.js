// Read flags after the symbol trap and propagate the original exception.
const marker = {};
const pattern = new Proxy(/b/g, {
  get(target, key) {
    if (key === "flags") throw marker;
    return target[key];
  },
});
let caught;
try {
  "b".replaceAll(pattern, "a");
} catch (error) {
  caught = error;
}
caught === marker;
