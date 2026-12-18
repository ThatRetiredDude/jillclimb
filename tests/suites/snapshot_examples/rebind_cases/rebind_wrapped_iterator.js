const use = record.bind(null);
const i = {
  next() {
    try {
      return { value: use(3) };
    } catch (e) {
      return { value: 99 };
    }
  },
};
const wrapped = Iterator.from(i);
i.next = 0;
Promise.resolve().then(() => wrapped.next().value).then(use);
record;
