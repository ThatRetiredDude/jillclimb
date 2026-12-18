let h, n = 0;
const source = {
  next() {
    try {
      h.next();
    } catch (e) {
      if (e instanceof TypeError) n++;
    }
    return { value: 1 };
  },
  return() {
    try {
      if (h.next().done) n += 10;
    } catch (e) {
      if (e instanceof TypeError) n += 100;
    }
    return {};
  },
};
h = Iterator.zip([source]);
h.return();
h = Iterator.zip([source]);
h.next();
h.return();
n === 111 && h.next().done;
