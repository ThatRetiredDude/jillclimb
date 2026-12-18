const bad = {};
let n = 0;
bad[Symbol.iterator] = function() {
  ++n;
  throw bad;
};
const missing = null;
missing?.(...bad);
try {
  missing(...bad, ++n);
} catch (e) {
  if (e !== bad) throw 1;
}
try {
  new missing(...bad);
} catch (e) {
  if (e !== bad) throw 2;
}
const f = x => {
  throw x;
};
try {
  f(...[bad]);
} catch (e) {
  if (e === bad) ++n;
}
n;
