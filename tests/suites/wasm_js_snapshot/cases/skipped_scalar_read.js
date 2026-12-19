let rejected = false;
try {
  table.get(1);
  table.get(0);
  count.value;
} catch (error) {
  rejected = error === null;
}
rejected && table.get(1) === null && count.value === 42;
