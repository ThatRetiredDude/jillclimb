// A detached parameter no longer tracks writes; the other frame still does.
first.args[0] = 40;
first.args[1] = 99;
second.args[1] = 3;
const row = zip.next().value;
const pair = new Pair();
let failed = false;
try {
  broken.next();
} catch (e) {
  failed = e instanceof TypeError;
}
first.read() === 42 && second.read() === 23 && stamped === Stamp
  && pair.left === first && pair.right === second && failed
  && Stamp[sym] === first && stamped.read() === 42
  && template() === saved && saved[0] === undefined
  && saved.raw[0] === "\\unicode"
  && re[sym] === second && matches.next().value[0] === "x"
  && matches.next().done
  && sparse[0] === view && view.owner === second && view[1] === 2
  && !(1 in sparse)
  && cursor.next().done && seen === "ab" && row[0] === first && row[1] === 42
  && zip.next().done && !registry.unregister(view)
  && large.every((n, i) => n === (1n << 80n) + BigInt(i));
