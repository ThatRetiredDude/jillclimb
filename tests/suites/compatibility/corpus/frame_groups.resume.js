// Grouping frames for verification must preserve each pending += operand.
const a = first.next("1"), b = middle.next("2"), c = last.next("3");
a.done && a.value === "a1" && b.done && b.value === "ab2"
  && c.done && c.value === "abc3" && trail === "abc3";
