// Replacing the element cannot recycle an earlier callback or reference key.
const third = publish(31, 1);
first() === 17 && second() === 29 && third() === 31;
