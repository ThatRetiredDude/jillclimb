throw 0;
class C extends Base {
  #x;
  static #y;
  field = this.#x;
  [this.#x];
  get #g() {}
  set #g(x) {}
  static {
    this.#y = 1;
  }
  #m(obj) {
    super.prop;
    return #x in obj;
  }
}
