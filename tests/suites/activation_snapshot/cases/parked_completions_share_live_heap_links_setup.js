class Counter {
  #n = 0;
  mark(digit) {
    this.#n = this.#n * 10 + digit;
    return this.#n;
  }
}
const Create = new Proxy(Counter.bind(null), {});
const cell = new Counter(), alias = cell;
const values = new Map([[cell, cell], ["other", cell]]).values();
const digit = /[24]/g;
let count = 0;
function* read(x) {
  try {
    yield x;
    return null;
  } finally {
    if (yield values.next().value) count = x.mark(+digit.exec("42")[0]);
  }
}
const a = read(alias), b = read(cell);
a.next().value === cell && b.next().value === cell
  && a.return(cell).value === alias && b.throw(alias).value === cell
  && count === 0;
