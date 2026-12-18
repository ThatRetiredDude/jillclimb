globalThis.calls++;
export const n = await new Promise(r => {
  globalThis.wake = r;
});
