// A mapper result stays internal even when opening the inner iterator fails.
let closed = 0;
const source = {
  next() {
    return { value: 1 };
  },
  return() {
    closed++;
    throw 7;
  },
};
const flatMap = Iterator.prototype.flatMap;
const invalid = [
  1234,
  "sample",
  Symbol("sample"),
  1234n,
  true,
  null,
  undefined,
];
let rejected = 0;
for (const value of invalid) {
  const helper = flatMap.call(source, () => value);
  try {
    helper.next();
  } catch (error) {
    if (error.message.includes("1234"))
      throw new Error("mapper result was disclosed");
    if (
      error instanceof TypeError
      && error.message === "iterator flatMap mapper must return an object"
      && helper.next().done
    ) rejected++;
  }
}
const valid = [1].values().flatMap(() => [1234]);
rejected === invalid.length && closed === rejected
  && valid.next().value === 1234 && valid.next().done;
