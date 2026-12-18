function f() {
  let x = 3;
  return eval(...["x"], x = 42);
}
f() === 42;
