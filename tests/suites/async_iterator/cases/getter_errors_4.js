w.next().catch(e => {
  if (e === reason) hits += 2;
});
