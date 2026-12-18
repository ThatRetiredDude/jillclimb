let arg = {
    valueOf() {
      throw 2;
    },
  },
  x = true;
x = x && ![].includes(7, arg) && [].indexOf(7, arg) === -1
  && [].lastIndexOf(7, arg) === -1;
try {
  [].at(arg);
  false;
} catch (e) {
  x && e === 2;
}
