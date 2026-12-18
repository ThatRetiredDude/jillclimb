let failed = false, completed = true, timers = [];
function stepPromiseTest() {
  Promise.resolve(1).then(function() {
    failed = true;
  });
  return "pass";
}
