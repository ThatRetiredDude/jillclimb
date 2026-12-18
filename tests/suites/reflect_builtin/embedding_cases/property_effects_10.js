let id = 9007199254740993n;
let o = {};
BigInt.prototype.toString = function() {
  throw 7;
};
let k = {
  toString() {
    return id;
  },
};
Reflect.set(o, k, 99) && o["9007199254740993"] === 99 && Reflect.has(o, id);
