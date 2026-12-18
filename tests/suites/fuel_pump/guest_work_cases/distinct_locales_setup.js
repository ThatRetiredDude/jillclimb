let reads = 0;
const tags = Array.from({ length: 64 }, (_, i) => "en-x-" + i);
tags.push({
  toString() {
    ++reads;
    return "EN-x-0";
  },
});
