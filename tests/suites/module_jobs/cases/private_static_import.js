import { value } from "self";
globalThis.rejected = 0;
globalThis.done = false;
import("self").catch(e => {
  if (e instanceof TypeError) rejected++;
});
Promise.resolve().then(() => done = value === 3);
