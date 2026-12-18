let x = 3;
function f() {
  let x = 17;
  return eval?.(...["x"]);
}
f() === 3;
