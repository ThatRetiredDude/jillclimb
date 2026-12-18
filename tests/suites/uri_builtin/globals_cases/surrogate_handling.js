let caught = 0;
try {
  encodeURIComponent("\uD800");
} catch (e) {
  if (e instanceof URIError) caught++;
}
try {
  decodeURI("%ED%A0%80");
} catch (e) {
  if (e instanceof URIError) caught++;
}
try {
  decodeURI(Symbol());
} catch (e) {
  if (e instanceof TypeError) caught++;
}
caught === 3 && decodeURI("\uDC00") === "\uDC00"
  && decodeURI("%2F%2f%23") === "%2F%2f%23"
  && escape("\uD800x") === "%uD800x" && unescape("%ud800x") === "\uD800x";
