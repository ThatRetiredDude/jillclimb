let a = new Array(4);
Array.prototype[1] = 7;
a[2] = null;
a[3] = true;
a.join() === ",7,,true" && a.join(null) === "null7nullnulltrue";
