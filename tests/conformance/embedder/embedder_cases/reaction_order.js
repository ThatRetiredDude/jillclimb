let failed = false, completed = false, timers = [], stage = 0;
Promise.resolve(1).then(function(n) {
  stage = n;
});
function stepPromiseTest() {
  if (stage === 1) {
    stage = 0;
    Promise.resolve(2).then(function(n) {
      stage = n;
    });
    return "pending";
  }
  completed = stage === 2;
  return "pass";
}
