export class C {
  #n = 0;
  add(n) {
    return this.#n += n;
  }
  has(c) {
    return #n in c;
  }
}
