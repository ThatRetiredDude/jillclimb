var count = 0, n = 1, observed = 0;
function visit(step) {
  n = 20;
  observed += step;
}
for (let n = 0, step = 7; n < 9; n++, --step) {
  if (n === 2) continue;
  if (n === 5) break;
  visit(step);
  count += n;
}
n * 1000 + count * 100 + observed;
