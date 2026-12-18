reads = "";
try {
  d.subtract({
    get days() {
      throw d;
    },
  }, opts);
  false;
} catch (e) {
  e === d && reads === "";
}
