w.next().catch(e => {
  if (e === reason) log = log * 10 + 3;
});
i.return = function() {
  if (this === i) log = log * 10 + 2;
  throw 4;
};
