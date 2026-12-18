function f() {
  let q = 42;
  return eval(...["q"]);
}
f() === 42;
