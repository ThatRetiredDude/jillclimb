const empty = Iterator.zip([]), indexed = Iterator.zip([[3, 5]]);
let closes = 0;
const source = {
  next() {
    return { value: 4 };
  },
  return() {
    closes++;
    return {};
  },
};
const keyed = Iterator.zipKeyed({ v: source });
const next = empty.next, close = indexed.return;
const failed = Iterator.zip([[], [42]], { mode: "strict" });
let error;
try {
  next.call(failed);
} catch (e) {
  error = e;
}
error instanceof TypeError && indexed.next === next && keyed.next === next
  && next.call(indexed).value[0] === 3
  && indexed.next.call(keyed).value.v === 4;
