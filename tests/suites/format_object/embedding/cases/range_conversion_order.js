var fmt = Intl.NumberFormat("en", { useGrouping: false });
var log = "";
var start = {};
start[Symbol.toPrimitive] = function(hint) {
  log = log + hint;
  return "9007199254740993";
};
var end = {
  valueOf: function() {
    log = log + "end";
    return 2;
  },
};
var result = fmt.formatRange(start, end);
log === "numberend" && result === "9007199254740993–2"
  && fmt.format(start) === "9007199254740993";
