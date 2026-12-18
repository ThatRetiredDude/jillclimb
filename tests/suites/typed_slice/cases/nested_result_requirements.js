const source = new Int8Array([11, 22]);
const target = new Uint16Array([71]);
let log = "";
function make(n) {
  if (arguments.length === 1) {
    if (source.subarray() !== target) throw 1;
    log += n;
  } else {
    log += "V";
  }
  return target;
}
source.constructor = { [Symbol.species]: make };
const item = {
  valueOf() {
    log += "X";
    return 3;
  },
};
try {
  source.slice();
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
try {
  Int8Array.of.call(make, item, 4);
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
log === "V2TV2T" && target[0] === 71;
