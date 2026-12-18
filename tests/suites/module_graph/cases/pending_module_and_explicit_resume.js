globalThis.answer = await new Promise(r => {
  globalThis.wake = r;
});
