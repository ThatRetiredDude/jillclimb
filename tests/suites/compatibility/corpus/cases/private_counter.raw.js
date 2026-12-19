// Both private accessor functions persist alongside the implicit BigInt zero.
class Counter {
  #count = 0n;
  get #value() { return this.#count; }
  set #value(n) { this.#count = n; }
  get current() { return this.#value; }
  next() { return ++this.#value; }
}
const counter = new Counter();
counter.current === 0n;
