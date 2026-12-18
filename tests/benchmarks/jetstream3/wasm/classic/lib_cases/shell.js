function print() {}
globalThis.console = { log: print, error: print, warn: print, debug: print };
globalThis.performance = { now: Date.now };
globalThis.Module = {
  preRun: [],
  postRun: [],
  noInitialRun: true,
  print,
  printErr: print,
};
globalThis.JetStream = {
  preload: { wasmBinary: "binary" },
  getBinary: benchmarkBytes,
};
