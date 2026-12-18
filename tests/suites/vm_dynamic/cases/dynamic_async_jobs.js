let x = 2, result = 0;
function make() {
  let x = -1;
  let A = (async () => {}).constructor;
  return A("y", "let t = await y; return eval(\"x+t\")");
}
make()(40).then(v => result = v);
result;
