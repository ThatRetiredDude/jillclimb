let A = (async () => {}).constructor;
let G = (async function*() {}).constructor;
let f = new A("x", "return await x");
let g = G("x", "yield await x");
let errors = 0;
try {
  new f();
} catch (e) {
  if (e instanceof TypeError) ++errors;
}
try {
  new g();
} catch (e) {
  if (e instanceof TypeError) ++errors;
}
try {
  A("await", "");
} catch (e) {
  if (e instanceof SyntaxError) ++errors;
}
try {
  G("yield", "");
} catch (e) {
  if (e instanceof SyntaxError) ++errors;
}
errors === 4 && f.name === "anonymous" && g.name === "anonymous"
  && f.length === 1 && g.length === 1
  && !("prototype" in f) && g.prototype !== G().prototype
  && Object.getPrototypeOf(f) === A.prototype
  && Object.getPrototypeOf(g) === G.prototype
  && Object.getPrototypeOf(g.prototype) === G.prototype.prototype
  && f.toString() === "async function anonymous(x\n) {\nreturn await x\n}"
  && g.toString() === "async function* anonymous(x\n) {\nyield await x\n}";
