const re = new RegExp("(:)|(x)", "u");
re.lastIndex = 17;
const out = "🐛:b".split(re);
const empty = re[Symbol.split]("c", 0);
out.length === 4 && out[0] === "🐛" && out[1] === ":"
  && out[2] === undefined && out[3] === "b"
  && empty.length === 0 && re.lastIndex === 17;
