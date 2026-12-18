const reason = {};
let n = 0;
function f() {
  n = n + 10;
  throw reason;
}
const list = {
  length: 2,
  get 0() {
    throw reason;
  },
  get 1() {
    n = 100;
  },
};
try {
  f.apply(null, list);
} catch (e) {
  if (e === reason) n = n + 1;
}
try {
  f.apply(null, []);
} catch (e) {
  if (e === reason) n = n + 1;
}
n;
