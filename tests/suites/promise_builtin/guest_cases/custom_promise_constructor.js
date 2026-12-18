let seen = 0;
function yes(n) {
  seen = seen * 10 + n;
  return false;
}
function no(n) {
  seen = seen * 10 - n;
  return false;
}
function C(executor) {
  if (new.target !== C || executor.length !== 2 || executor.name !== "")
    throw 1;
  executor();
  executor(yes, no);
  this.value = seen;
}
C.resolve = Promise.resolve;
C.reject = Promise.reject;
C.withResolvers = Promise.withResolvers;
const a = C.resolve(4);
const b = C.reject(1);
const d = C.withResolvers();
a.value === 0 && b.value === 4 && d.promise.value === 39
  && d.resolve === yes && d.reject === no;
