w.throw(17).catch(e => {
  if (e.name === "TypeError") log = log * 10 + 5;
});
