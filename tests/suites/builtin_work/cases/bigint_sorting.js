BigInt.prototype.toString = function() {
  throw 1;
};
const big = 10000000000000000000002n;
const ary = [3n, big, -7n, 0n, 22];
const copy = ary.toSorted();
let threw = false;
try {
  ary.sort(() => 3n);
} catch (e) {
  threw = e instanceof TypeError;
}
threw && ary[0] === 3n && copy[0] === -7n && copy[1] === 0n
  && copy[2] === big && copy[3] === 22 && copy[4] === 3n;
