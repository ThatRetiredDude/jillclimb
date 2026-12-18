var marker = {}, log = "", caught;
function inner() {
  return "zz".replaceAll("z", function() {
    return "$&";
  });
}
try {
  "bb".replaceAll("b", function(word, i) {
    log += i;
    if (i) throw marker;
    return inner();
  });
} catch (e) {
  caught = e;
}
var result = "𐀀".replaceAll("", inner);
log === "01" && caught === marker && result === "$&$&\ud800$&$&\udc00$&$&";
