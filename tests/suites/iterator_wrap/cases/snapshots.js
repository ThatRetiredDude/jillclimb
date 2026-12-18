function make() {
  let n = 0;
  return {
    next() {
      return { value: ++n, done: false };
    },
  };
}
const i = make(), w = Iterator.from(i), alias = w;
const broken = { next: {} }, blocked = Iterator.from(broken);
broken.next = i.next.bind(i);
i.next = 0;
w.next().value;
