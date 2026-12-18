function f(x = 11) {
  let a = [];
  for (let i = 0; i < 3; i++) { a[i] = () => i + x; }
  return a[1]() + a[2]();
}
f() === 25;
