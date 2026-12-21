// Iterator methods and zip options must not echo rejected values.
let checks = 0;
for (const value of [1234, 5678]) {
  const reject = op => {
    try {
      op();
    } catch (error) {
      if (error instanceof TypeError && !error.message.includes(String(value)))
        checks++;
    }
  };
  reject(() => Iterator.from({ [Symbol.iterator]: () => value }));
  reject(() => Iterator.concat({ [Symbol.iterator]: value }));
  reject(() => Iterator.zip([], { mode: value }));
  reject(() => Iterator.zipKeyed({}, { mode: "longest", padding: value }));
}
const valid = Iterator.from([1234]);
checks === 8 && valid.next().value === 1234 && valid.next().done;
