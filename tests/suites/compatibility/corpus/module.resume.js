// Updating a live export must not replace the module's metadata or closure.
Object.getPrototypeOf(saved.meta) === null && saved.meta.read() === 40
  && saved.step(2) === saved.meta && saved.meta.read() === 42;
