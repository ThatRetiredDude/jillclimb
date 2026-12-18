class Counter {
  constructor(n) {
    this.n = n;
  }
  step(d) {
    this.n += d;
    return Counter;
  }
  static of(n) {
    return new Counter(n);
  }
}
let C = Counter;
Counter = null;
let x = C.of(7);
x.step(4) === C && x.n === 11 && x.constructor === C;
