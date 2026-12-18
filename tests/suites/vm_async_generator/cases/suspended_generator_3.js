it.next(21).then(r => {
  if (r.done) n = r.value;
});
n;
