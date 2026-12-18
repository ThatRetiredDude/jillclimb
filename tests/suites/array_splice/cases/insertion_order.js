const a = [1, 2];
let order = 0;
a.constructor = {};
const result = {
  set length(n) {
    if (n !== 0) throw 7;
    order = 1;
  },
};
a.constructor[Symbol.species] = function() {
  return result;
};
Object.defineProperty(a, "1", {
  get: function() {
    order = order * 10 + 2;
    return 2;
  },
  set: function(n) {
    if (n !== 11) throw 8;
    order = order * 10 + 5;
  },
});
Object.defineProperty(a, "0", {
  get: function() {
    order = order * 10 + 3;
    return 1;
  },
  set: function(n) {
    if (n !== 10) throw 9;
    order = order * 10 + 4;
  },
});
a.splice(0, 0, 10, 11, 12) === result && order === 12345
  && a.length === 5 && a[2] === 12 && a[3] === 1 && a[4] === 2;
