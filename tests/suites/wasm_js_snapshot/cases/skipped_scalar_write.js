// Each skipped assignment must fail before committing an external key.
const token = {};
let failures = 0;
try {
  table.set(0, {});
} catch (error) {
  if (error === null && table.get(0) === null) {
    failures++;
  }
}
try {
  cell.value = {};
} catch (error) {
  if (error === null && cell.value === null) {
    failures++;
  }
}
table.set(0, token);
cell.value = token;
failures === 1 && table.get(0) === token && cell.value === token;
