it.return = 1;
var [{ index: i }, ...xs] = it;
i + xs.length + xs[3].index;
