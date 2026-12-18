let n = 0, k = Symbol("key");
class C {
  [++n] = ++n;
  static [++n] = new C();
  [k] = () => C;
  [++n] = ++n;
}
let x = C[2], y = new C();
x[1] === 4 && x[3] === 5 && y[1] === 6 && y[3] === 7
  && x[k].name === "[key]" && x[k]() === C && x[k] !== y[k];
