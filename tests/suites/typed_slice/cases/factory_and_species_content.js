const source = new Uint8Array([7]);
const target = new BigInt64Array([29n]);
let log = "";
function make(n) {
  log += arguments.length === 1 ? n : "V";
  return target;
}
source.constructor = { [Symbol.species]: make };
const result = Uint8Array.from.call(make, [31n]);
try {
  source.slice(0, 0);
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
try {
  source.subarray();
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
log === "10TVT" && result === target && target[0] === 31n && source[0] === 7;
