// Mapped cells with unequal name lengths must remain distinct. The
// queued handlers captured their original values, not those cells.
saved.args[0] = 1;
gate.resolve(saved.target.total);
globalThis.check = () =>
  calls === 1 && Array.isArray(result)
  && result.length === 1 && result[0] === 42;
saved.sum() === 3 && saved.target.total === 42 && calls === 1 && !result;
