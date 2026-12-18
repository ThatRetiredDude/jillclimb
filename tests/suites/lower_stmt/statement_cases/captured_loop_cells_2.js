let a, b;
for (let i = 0; i < 2; ++i) {
  if (i === 0) a = () => i;
  else b = () => i;
}
a() * 10 + b();
