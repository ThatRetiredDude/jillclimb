Object.setPrototypeOf(home, {
  set [symbol](v) {
    trace += "!";
    this.value = v;
  },
});
const second = g.next(key);
first.value === 1 && !first.done && second.value === 2 && !second.done
  && trace === "";
