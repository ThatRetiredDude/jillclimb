let saved, caught = false;
class C {
  #x = (saved = this, Object.preventExtensions(this), 1);
  #y = this.#later;
  #later = 3;
  static check(o) {
    return (#x in o) && o.#x === 1 && !(#y in o) && !(#later in o);
  }
}
try {
  new C();
} catch (e) {
  caught = e.name === "TypeError";
}
caught && C.check(saved) && !("#x" in saved);
