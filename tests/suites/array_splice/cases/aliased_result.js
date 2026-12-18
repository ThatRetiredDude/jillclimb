const a = [1, 2, 3, 4];
a.constructor = {};
a.constructor[Symbol.species] = function(n) {
  if (n !== 2) throw 1;
  return a;
};
const b = a.splice(1, 2, 9);
a === b && a.length === 3 && a[0] === 2 && a[1] === 9 && !(2 in a);
