function pair(a, b) {
  return [a, b];
}
function C(a, b, c, d) {
  if (new.target !== C) throw 1;
  this.sum = a + b * 10 + c * 100 + d * 1000;
}
new C(1, ...pair(...[2], 3), ...[], 4).sum;
