let caught = false;
try {
  b.next(true);
} catch (err) {
  caught = err === cell;
}
caught && b.next().done && count === 4 && digit.lastIndex === 1;
