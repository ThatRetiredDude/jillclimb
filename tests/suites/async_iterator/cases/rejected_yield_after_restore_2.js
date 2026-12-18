w.next().catch(e => {
  if (e === reason) log = log * 10 + 2;
});
i.return = function() {
  if (this === i) log = 1;
  throw 9;
};
d.reject(reason);
