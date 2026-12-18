let errors = 0;
try {
  pending.get();
} catch (e) {
  if (e.name === "ReferenceError") errors++;
}
let item = pending.enter(7);
item.target === B && item.n === 7 && item.read() === 8 && item === pending.get()
  && errors === 1 && total === 7;
