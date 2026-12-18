// A module leaves its own environment and import.meta object reachable from a script.
export let value = 40;
export function step(n) { value += n; return import.meta; }
export function request() { return import("missing"); }
import.meta.read = () => value;
globalThis.saved = {meta: import.meta, step, request};
