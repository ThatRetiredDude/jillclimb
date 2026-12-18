import copy, { n, inc } from "./1.mjs";
inc();
log += copy + "|" + n;
globalThis.finish = () => {
  inc();
  log += "|" + n;
};
