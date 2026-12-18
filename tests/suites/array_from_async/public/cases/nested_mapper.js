var ok = false, trace = 0;
var nested = function(n, i) {
  trace = trace * 10 + n;
  return Array.fromAsync({ 0: n, length: 1 }, v => v + i);
};
Array.fromAsync({ 0: 2, 1: 3, length: 2 }, nested).then(a => {
  ok = a.length === 2 && a[0][0] === 2 && a[1][0] === 4 && trace === 23;
});
trace === 0;
