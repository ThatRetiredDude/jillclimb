let entered = false, resumed = false, error;
function guest() {
  entered = true;
}
async function task() {
  await 0;
  resumed = true;
  try {
    guest();
  } catch (e) {
    error = e;
  }
}
task();
drain();
resumed && !entered && error instanceof RangeError;
