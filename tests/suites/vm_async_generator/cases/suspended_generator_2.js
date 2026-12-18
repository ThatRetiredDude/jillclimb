it.next(7).then(r => {
  if (!r.done) n = r.value;
});
n;
