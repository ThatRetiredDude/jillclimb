let ok = false;
String.prototype[Symbol.iterator] = undefined;
Array.fromAsync("\ud83d\ude00\ud800").then(a => {
  ok = a.length === 3 && a[0] === "\ud83d"
    && a[1] === "\ude00" && a[2] === "\ud800";
});
String.prototype[Symbol.iterator] = function() {
  throw 1;
};
!ok;
