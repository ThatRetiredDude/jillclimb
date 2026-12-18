const log = [];
let buffer = new ArrayBuffer(1);
Promise.resolve().then(() => {
  log.push(1);
  detachArrayBuffer(buffer);
})
  .then(() => log.push(3));
Promise.resolve().then(() => log.push(2));
if (buffer.byteLength !== 1 || log.length) throw 0;
runQueuedPromiseJobs();
runQueuedPromiseJobs();
log.join() === "1,2,3" && buffer.byteLength === 0;
