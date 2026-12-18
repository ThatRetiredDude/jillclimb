var log = "";
var subject = {
  toString: function() {
    log += "s";
    return "i";
  },
};
var list = {};
Object.defineProperty(list, "length", {
  get: function() {
    log += "l";
    return {
      valueOf: function() {
        log += "n";
        return 3;
      },
    };
  },
});
Object.defineProperty(list, 1, {
  get: function() {
    log += "1";
    return {
      toString: function() {
        log += "v";
        list[2] = {
          toString: function() {
            log += "2";
            return "fr";
          },
        };
        return "AZJ-Cyrl";
      },
    };
  },
});
var answer = String.prototype.toLocaleUpperCase.call(subject, list);
log === "sln1v2" && answer === "\u0130"
  && "I\u0301".toLocaleLowerCase("lit") === "i\u0307\u0301"
  && "i".toLocaleUpperCase(["es", "tur"]) === "I";
