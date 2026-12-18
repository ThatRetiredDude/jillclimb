import { n } from "./1.mjs";
log += "M" + n;
Promise.resolve().then(() => {
  log += "B" + n;
});
globalThis.finish = () => log += "F" + n;
