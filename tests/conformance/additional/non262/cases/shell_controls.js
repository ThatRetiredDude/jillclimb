var a = [NaN];
a.index = 42;
assertEqArray(a, [NaN]);
reportCompare(true, true);
