// Verify each reconstructed index through the guest operation that uses it.
const instance = new Bound(), row = rows.next().value;
instance instanceof First && instance.value === 1
  && new Second().value === 2 && new Third().value === 3
  && new Fourth().value === 4
  && early.next().value.segment === "b" && late.next().value.segment === "c"
  && late.next().done && early.next().value.segment === "c" && early.next().done
  && Object.keys(row).join() === "b,a,c"
  && row.b === 0 && row.a === 1 && row.c === 2 && row[key] === 3 && calls === 4;
