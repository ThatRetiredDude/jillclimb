var v = new Uint16Array(a, 0, 3), ok = true;
for (let i = 1; i <= 127; i++) {
  v.fill(i);
  v.reverse();
  v.copyWithin(1, 0);
  if (v[0] !== i || v[1] !== i || v[2] !== i) ok = false;
}
ok;
