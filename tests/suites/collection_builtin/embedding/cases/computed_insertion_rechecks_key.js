function check(map, key, expected) {
  map.set(key, undefined);
  let calls = 0, rejected = false;
  function compute(k) {
    "use strict";
    if (this !== undefined || !Object.is(k, expected)) throw "arguments";
    calls++;
    map.set(k, 1);
    return 2;
  }
  try {
    map.getOrInsertComputed(key, {});
  } catch (e) {
    rejected = e instanceof TypeError;
  }
  return rejected && map.getOrInsertComputed(key, compute) === undefined
    && calls === 0
    && map.delete(key) && map.getOrInsertComputed(key, compute) === 2
    && calls === 1 && map.get(expected) === 2;
}
let map = new Map(), symbol = Symbol();
check(map, -0, 0) && map.size === 1 && check(new WeakMap(), symbol, symbol);
