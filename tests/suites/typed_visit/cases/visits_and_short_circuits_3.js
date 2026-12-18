var a = new Int8Array(0);
function no() {
  throw 8;
}
a.find(no) === undefined && a.findLastIndex(no) === -1 && !a.some(no)
  && a.every(no);
