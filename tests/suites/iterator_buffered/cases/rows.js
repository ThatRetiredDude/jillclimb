const a = [0, 1, 2, 3, 4, 5, 6], h = a.values().chunks(3);
const rows = h.toArray();
if (
  rows.length !== 3 || rows[0].length !== 3 || rows[1][2] !== 5
  || rows[2].length !== 1 || rows[2][0] !== 6
) throw 1;
const w = a.values().windows(3, "allow-partial");
for (let i = 0; i < 5; i++) {
  const row = w.next().value;
  if (row.length !== 3 || row[0] !== i || row[1] !== i + 1 || row[2] !== i + 2)
    throw 2;
  row[1] = 99;
  row[2] = 33;
}
const small = a.values().windows(1), first = small.next().value;
w.next().done && h.next().done && first[0] === 0
  && first !== small.next().value && small.next().value[0] === 2;
