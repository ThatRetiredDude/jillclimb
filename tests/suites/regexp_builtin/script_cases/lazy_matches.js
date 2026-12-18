const re = new RegExp("", "ug");
re.lastIndex = 1;
const it = re[Symbol.matchAll]("x🐛");
re.lastIndex = 7;
const first = it.next();
const second = it.next();
first.done === false && first.value.index === 1
  && second.value.index === 3 && it.next().done
  && it.next().done && re.lastIndex === 7;
