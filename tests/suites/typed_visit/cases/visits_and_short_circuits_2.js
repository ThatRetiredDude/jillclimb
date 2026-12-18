var a = new Int16Array([1, 2, 3]);
var n = 0;
!a.every(function(x) {
  n++;
  return x < 2;
}) && a.some(function(x) {
  n++;
  return x === 1;
}) && n === 3;
