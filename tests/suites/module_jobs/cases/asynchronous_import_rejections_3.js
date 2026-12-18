globalThis.calls = 0;
const get = () => import("dep");
globalThis.marker = {};
