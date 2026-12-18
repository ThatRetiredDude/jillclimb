const m = new Map(), w = new WeakMap(), k = {};
let calls = 0;
function insert(key) {
  ++calls;
  if (!Object.is(key, 0)) throw "key";
  return w.getOrInsertComputed(k, obj => {
    m.set(key, 1);
    w.set(obj, 2);
    return undefined;
  });
}
m.getOrInsertComputed(-0, insert) === undefined
  && m.has(0) && m.size === 1 && w.has(k) && w.get(k) === undefined
  && m.getOrInsertComputed(0, insert) === undefined && calls === 1;
