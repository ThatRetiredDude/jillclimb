it.return(Promise.reject(2)).then(r => {
  if (!r.done) n = r.value;
});
it.return(4).then(r => {
  if (!r.done) n = n * 10 + r.value;
});
it.next().then(r => {
  if (r.done) n = n * 10 + r.value;
});
