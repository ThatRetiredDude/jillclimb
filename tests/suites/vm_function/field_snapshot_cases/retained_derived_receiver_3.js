try {
  pending.enter(4);
} catch (e) {
  if (e.name === "ReferenceError") errors++;
}
errors === 2 && total === 11 && item === pending.get() && item.read() === 8;
