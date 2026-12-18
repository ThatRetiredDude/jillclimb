let first;
const units = Array.prototype.flatMap.call("a\ud800", (x, i, o) => {
  if (i === 0) first = o;
  else if (first !== o) throw 1;
  return [x];
});
const target = new Uint8Array(2);
const source = [{
  valueOf() {
    source[1] = 3;
    return 258;
  },
}, 0];
source.constructor = {
  [Symbol.species]: function() {
    return target;
  },
};
const result = source.flat();
const copy = Array.prototype.flat.call(target);
units.length === 2 && units[0] === "a" && units[1] === "\ud800"
  && result === target && copy.length === 2 && copy[0] === 2 && copy[1] === 3;
