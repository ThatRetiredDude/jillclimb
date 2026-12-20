import { value } from "self";
globalThis.rejected = 0;
globalThis.done = false;
import("self").catch(e => {
  if (e instanceof TypeError && e.message === 'cannot reuse private module "self"') rejected++;
});
Promise.resolve().then(() => done = value === 3);
