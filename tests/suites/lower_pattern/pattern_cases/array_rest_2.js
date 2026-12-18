it.return = 1;
let [, , , , , , x = 7, ...tail] = it;
x + tail.length;
