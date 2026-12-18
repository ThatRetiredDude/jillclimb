C.resolve = () => ({
  then: yes => {
    saved = yes;
    throw 3;
  },
});
C.all([0]);
saved(7);
count === 1 && rejected === 3;
