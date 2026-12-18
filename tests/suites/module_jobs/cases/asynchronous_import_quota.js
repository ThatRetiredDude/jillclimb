try {
  await new Promise(r => {
    globalThis.wake = r;
  });
} catch (e) {}
