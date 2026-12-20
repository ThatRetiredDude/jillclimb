const runTest = test;
let reminders;
test = function(store, render) {
  reminders = store;
  return runTest(store, render);
};
new Benchmark().runIteration(0).then(() =>
  reminders.remindersCount > 0 && reminders.remindersCount < 100
  && reminders.completedRemidersCount === 0
  && reminders.allTimeCompletedTags.size > 0
);
