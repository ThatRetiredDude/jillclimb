a.return(42).then(x => {
  if (x.done && x.value === 42) got += "z";
});
true;
