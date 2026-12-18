let seen = 0;
function C(executor) {
  executor(undefined, 1);
  seen = 1;
  try {
    executor();
  } catch (e) {
    seen = 2;
  }
  throw 9;
}
C.withResolvers = Promise.withResolvers;
try {
  C.withResolvers();
} catch (e) {
  seen = seen * 10 + e;
}
seen;
