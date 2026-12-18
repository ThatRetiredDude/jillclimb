let calls = "";
class Store {
  #n = 0;
  get #slot() {
    calls += "g";
    return this.#n;
  }
  set #slot(n) {
    calls += "s";
    this.#n = n;
  }
  get value() {
    return this.#slot;
  }
  set value(n) {
    this.#slot = n;
  }
}
const store = new Store();
const iter = [3, 7].values();
const alias = iter;
store.value = iter.next().value;
