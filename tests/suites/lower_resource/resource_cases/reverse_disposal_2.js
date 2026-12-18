let n = 0, r = {};
r[Symbol.dispose] = () => n++;
for (let i = 0; i < 3; i++) {
  if (i === 1) continue;
  using a = r;
  if (i === 2) break;
}
n;
