function done(x) {
  if (x.done && x.value === 17) ok++;
}
w.next(3).then(done);
w.return(3).then(done);
w.throw().then(undefined, e => {
  if (e === 7) ok++;
});
ok === 0 && log === "nextdonevaluereturndonevaluethrow";
