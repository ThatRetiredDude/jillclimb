(() => {
  let count = 0;
  Promise.resolve().then(() => ++count).then(() => ++count);
  runQueuedPromiseJobs();
  return count === 2;
})();
