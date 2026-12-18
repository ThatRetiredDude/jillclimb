let g = child();
let source =
  "(class { #n=7; read(x) { return eval(\"x.#n\") } indirect(x) { return (0,eval)(\"x.#n\") } })";
let C = eval(source), D = g.eval(source);
let p = new C(), q = new D();
function throwsAs(f, proto) {
  try {
    f();
  } catch (e) {
    return Object.getPrototypeOf(e) === proto;
  }
  return false;
}
