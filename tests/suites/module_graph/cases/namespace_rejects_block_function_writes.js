import * as ns from "0";
export const alias = 42;
globalThis.alias = globalThis.extra = 0;
Object.setPrototypeOf(globalThis, ns);
