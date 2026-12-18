let n = 0;
class C {
  static [++n] = ++n;
  static {
    n += this[1];
  }
  static [++n] = this.later();
  [++n]() {}
  static later() {
    return n;
  }
}
n === 8 && C[1] === 4 && C[2] === 8 && C.prototype[3].name === "3";
