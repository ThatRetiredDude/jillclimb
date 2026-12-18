const marker = {}, target = {};
let failed = 0;
const bad = [];
Object.defineProperty(bad, "0", {
  get: function() {
    throw marker;
  },
});
const a = [8, [bad]];
a.constructor = {};
a.constructor[Symbol.species] = function() {
  return target;
};
try {
  a.flat(2);
} catch (e) {
  if (e === marker) failed++;
}
const empty = [];
Object.defineProperty(empty, "constructor", {
  get: function() {
    throw marker;
  },
});
try {
  empty.flat(1n);
} catch (e) {
  if (e instanceof TypeError) failed++;
}
failed === 2 && target[0] === 8 && !(1 in target) && [1].flat()[0] === 1;
