let target = {
  set length(n) {
    throw n;
  },
};
let a = [3, 4];
let count = 0;
function make(n) {
  count = n;
  return target;
}
a.constructor = { [Symbol.species]: make };
try {
  a.slice(-1);
  false;
} catch (e) {
  e === 1 && count === 1 && target[0] === 4;
}
