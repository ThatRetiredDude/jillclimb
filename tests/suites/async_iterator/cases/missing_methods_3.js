i.return = () => {
  n = 1;
  return {};
};
w.throw(57).catch(e => {
  if (e.name === "TypeError") n += 2;
});
