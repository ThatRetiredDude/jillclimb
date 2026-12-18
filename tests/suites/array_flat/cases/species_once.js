const t = {
  set 0(x) {
    throw 1;
  },
  set length(n) {
    throw 2;
  },
};
let calls = 0;
const x = [1, 2];
Object.defineProperty(x, "constructor", {
  get: function() {
    throw 3;
  },
});
const a = [x, x];
a.constructor = {};
a.constructor[Symbol.species] = function(n) {
  if (n !== 0) throw 4;
  calls++;
  return t;
};
a.flat() === t && t[0] === 1 && t[3] === 2 && calls === 1;
