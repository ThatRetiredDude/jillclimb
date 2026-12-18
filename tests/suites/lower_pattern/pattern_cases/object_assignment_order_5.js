let x = 7;
try {
  let { x = x } = {};
} catch {
  x++;
}
x;
