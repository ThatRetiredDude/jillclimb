let order = 0;
const target = {
  set 0(x) {
    throw 99;
  },
  set length(x) {
    if (x !== 3 || this[0] !== 8 || this[1] !== 9) throw 98;
    order = order * 10 + 3;
  },
};
const src = [8];
src.constructor = {};
src.constructor[Symbol.species] = function(n) {
  if (n !== 0) throw 97;
  order = 1;
  return target;
};
Object.defineProperty(src, Symbol.isConcatSpreadable, {
  get: function() {
    order = order * 10 + 2;
    return undefined;
  },
});
src.concat(9, new Array(1)) === target && order === 123 && !(2 in target);
