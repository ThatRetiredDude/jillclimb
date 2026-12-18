const x = Symbol("k"), y = Symbol("k"), original = { [x]: 2, [y]: 3 };
let log = "", base = original;
const key = {
  name: x,
  [Symbol.toPrimitive](hint) {
    if (hint !== "string") throw 1;
    log += this.name === x ? "x" : "y";
    return this.name;
  },
};
let index = key;
async function add() {
  return base[index] += await 4;
}
async function set() {
  return base[index] = await 5;
}
Promise.resolve().then(() => {
  log += "m";
  original[x] = 100;
  key.name = y;
  base = index = null;
});
add().then(value => {
  log += "a" + value;
});
set().then(value => {
  log += "s" + value;
});
log === "x" && original[x] === 2 && original[y] === 3;
