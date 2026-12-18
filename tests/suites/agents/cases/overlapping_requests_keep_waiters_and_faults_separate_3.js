a.getReport() === null && Atomics.load(words, 1) === 0
  && Atomics.notify(words, 0) === 1 && read() === "0"
  && Atomics.load(words, 1) === 1;
