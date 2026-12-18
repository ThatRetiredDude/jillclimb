(() => {
  const bytes = new ArrayBuffer(1);
  Promise.resolve().then(() => detachArrayBuffer(bytes));
  runQueuedPromiseJobs();
  return bytes.detached;
})();
