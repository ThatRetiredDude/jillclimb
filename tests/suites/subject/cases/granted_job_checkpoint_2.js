Promise.resolve().then(() => {
  throw 1;
});
runQueuedPromiseJobs();
