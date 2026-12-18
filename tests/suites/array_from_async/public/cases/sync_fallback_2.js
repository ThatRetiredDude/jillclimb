var ok = false;
Array.fromAsync("a🦭b").then(v => {
  ok = v.length === 3 && v[1] === "🦭";
});
!ok;
