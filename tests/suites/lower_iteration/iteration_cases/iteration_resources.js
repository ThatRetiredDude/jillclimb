let log = 0, step = 0, it = {}, item = { tag: 2 };
item[Symbol.dispose] = function() {
  log = log * 10 + this.tag;
};
it[Symbol.iterator] = () => it;
it.next = () => ++step > 2 ? { done: true } : { value: item };
it.return = () => {
  log = log * 10 + 3;
  return {};
};
