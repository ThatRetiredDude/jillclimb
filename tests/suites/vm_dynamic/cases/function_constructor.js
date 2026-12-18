let x = 7;
function make() {
  let x = 11;
  return new Function("y", "return x+y");
}
let f = make();
f(5);
