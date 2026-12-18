function test(direct) {
  const re = /(.)/g;
  let log = "";
  function replace(match, capture, index) {
    log += RegExp.$1;
    if (index === 0)
      return {
        toString() {
          /(q)/.exec("q");
          re.lastIndex = 9;
          return capture;
        },
      };
    return capture;
  }
  const value = direct
    ? re[Symbol.replace]("aB", replace)
    : "aB".replace(re, replace);
  return value === "aB" && log === "Bq" && RegExp.$1 === "q"
    && re.lastIndex === 9;
}
test(true) && test(false);
