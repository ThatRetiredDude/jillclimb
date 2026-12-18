let observed, rejected = false;
task.then(x => {
  observed = x;
}, x => {
  observed = x;
  rejected = true;
});
