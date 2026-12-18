r instanceof RegExp && "cc".match(/(c)\1/)[1] === "c"
  && "cc".replace(/(c)\1/, "$1") === "c" && /(c)\1/.exec("cc")[1] === "c";
