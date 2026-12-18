let x = 3;
function f() {
  let x = 17;
  return (0, eval)(...["x"]);
}
f() === 3;
