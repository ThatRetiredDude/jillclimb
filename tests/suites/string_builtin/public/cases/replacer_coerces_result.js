var calls = 0;
var subject = "𐀀z!";
var replacement = {};
replacement.toString = function() {
  calls++;
  return "$&";
};
var answer = subject.replace("z", function(part, index, s) {
  "use strict";
  if (this !== undefined || part !== "z" || index !== 2 || s !== subject)
    throw 1;
  return replacement;
});
answer === "𐀀$&!" && calls === 1;
