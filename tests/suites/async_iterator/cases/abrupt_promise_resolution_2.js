w.next().catch(e => {
  if (e === reason) log = log * 10 + 3;
});
