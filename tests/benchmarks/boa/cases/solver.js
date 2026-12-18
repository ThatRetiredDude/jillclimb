ok = false;
solver.setDisplayFunction(function(field) {
  var sum = 0;
  for (var j = 0; j < 128; j++)
    sum += Math.floor(1000 * field.getDensity(j, j));
  ok = sum === 23233;
});
