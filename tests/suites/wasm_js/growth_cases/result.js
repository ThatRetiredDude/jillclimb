let result;
try {
  result = x.next() === 1n ? 1 : 0;
} catch (error) {
  result = error === null && x.next() === 2n ? 2 : 0;
}
result;
