var a = new Uint8Array([1, 2, 3, 2]);
var two = function(x) {
  return x === 2;
};
a.findIndex(two) === 1 && a.findLastIndex(two) === 3 && a.findLast(two) === 2
  && a.find(function(x, i) {
    a[i] = 9;
    return true;
  }) === 1 && a[0] === 9;
