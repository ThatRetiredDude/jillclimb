// Acquiring and stepping an iterator reject primitives without echoing them.
let rejected = 0;
for (const value of [1234, "sample", Symbol("sample")]) {
  for (const iterator of [value, { next: () => value }]) {
    try {
      for (const item of { [Symbol.iterator]: () => iterator }) throw 1;
    } catch (error) {
      if (error.message.includes("1234"))
        throw new Error("iterator result was disclosed");
      if (
        error instanceof TypeError
        && error.message === "iterator result must be an object"
      )
        rejected++;
    }
  }
}
let sum = 0;
for (const value of [1234]) sum += value;
rejected === 6 && sum === 1234;
