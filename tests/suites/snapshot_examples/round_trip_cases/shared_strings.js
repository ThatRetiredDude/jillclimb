let s = "\uD800", old = "";
for (var i = 0; i < 2048; ++i) {
  s += "XY";
  if (i === 127) old = s;
}
s += "\uD800";
