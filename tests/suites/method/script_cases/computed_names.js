let k = Symbol("f");
let o = {
  [k](n) {
    return this === o && n === 3;
  },
};
class C {
  static [k]() {
    return this === C;
  }
}
o[k].name === "[f]" && o[k](3) && C[k].name === "[f]"
  && C[k]() && C[Symbol("f")] === undefined;
