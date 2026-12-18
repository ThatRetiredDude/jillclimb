w.return(v).then(x => {
  ok = x.done && x.value === v;
});
