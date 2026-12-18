import { Base } from "./2.mjs";
export class Derived extends Base {
  #n;
  *walk(x) {
    this.#n = x;
    const v = yield x;
    return this.#n += super.scale(v);
  }
  read() {
    return this.#n;
  }
}
