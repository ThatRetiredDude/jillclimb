let pulls = 0, closes = 0;
const pad = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return { value: ++pulls };
  },
  return() {
    closes++;
    return {};
  },
};
const empty = Iterator.zip([], { mode: "longest", padding: pad });
if (!empty.next().done || pulls !== 0 || closes !== 1) throw 1;
const h = Iterator.zip([[], [4, 5], []], { mode: "longest", padding: pad });
const a = h.next(), b = h.next(), c = h.next();
pulls === 3 && closes === 2 && a.value[0] === 1 && a.value[1] === 4
  && a.value[2] === 3
  && b.value[0] === 1 && b.value[1] === 5 && b.value !== a.value && c.done;
