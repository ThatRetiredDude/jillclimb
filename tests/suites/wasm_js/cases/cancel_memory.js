try {
  new WebAssembly.Memory({ initial: 0 });
  true;
} catch (error) {
  if (!(error instanceof RangeError)) throw error;
  false;
}
