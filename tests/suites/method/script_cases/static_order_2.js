let k = Symbol();
class C {
  static [k] = 9;
  static value;
  static seen = this.value === undefined;
}
C[k] === 9 && C.seen;
