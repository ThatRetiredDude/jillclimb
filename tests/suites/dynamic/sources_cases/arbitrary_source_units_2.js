saved.toString() === text && saved() === scalar + high + scalar
  && make() === low + "\\uD800" && make.toString().includes(low)
  && re.test(high) && re.test(low) && !re.test(scalar)
  && re.source === "[" + high + "-\\uDFFF]" && escaped === low;
