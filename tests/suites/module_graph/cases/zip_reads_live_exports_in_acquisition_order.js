let seen = "";
export let a = {
  get next() {
    seen += "n";
    return () => ({ done: true });
  },
  return() {
    seen += "r";
    throw 2;
  },
};
fails(() => Iterator.zip([a], ns), ReferenceError);
if (seen !== "") throw 3;
fails(() => Iterator.zipKeyed(ns), ReferenceError);
if (seen !== "nr") throw 4;
export let mode = [7];
a = [8];
const both = Iterator.zipKeyed(ns), row = both.next().value;
if (row.a !== 8 || row.mode !== 7 || !both.next().done) throw 5;
mode = "strict";
const unequal = Iterator.zip([[1], []], ns);
mode = "longest";
fails(() => unequal.next(), TypeError);
if (!unequal.next().done || seen !== "nr") throw 6;
