// Both operations resume where they stopped, despite changed inputs.
scope.bb = 99;
input[0] = 0;
const sum = write.next(2), values = list.next(1);
sum.done && sum.value === 42 && bb === 42 && scope.bb === 99
  && scope.aa === 3 && scope.longer === 3 && calls === 1
  && values.done && values.value.join() === "20,21,1";
