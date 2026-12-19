try {
  new WebAssembly.Global({ value: "i32" });
  true;
} catch (error) {
  if (!(error instanceof RangeError)) throw error;
  false;
}
