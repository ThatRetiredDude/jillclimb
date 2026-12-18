let log = "", context = {}, src = {};
src[Symbol.iterator] = function() {
  let k = 0;
  return {
    next() {
      log += "n";
      return { done: k === 2, value: k++ };
    },
  };
};
function C(n) {
  log += "c" + n;
  return new BigInt64Array(n + 1);
}
function map(value, i) {
  if (this !== context || arguments.length !== 2 || i !== value) throw 3;
  log += "m" + i;
  return {
    valueOf() {
      log += "v";
      return -1n;
    },
  };
}
let r = Uint8Array.from.call(C, src, map, context);
log === "nnnc2m0vm1v" && r.length === 3 && r[0] === -1n && r[1] === -1n
  && r[2] === 0n;
