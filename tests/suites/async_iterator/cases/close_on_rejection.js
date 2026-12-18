let w, i = {}, n = 0, done, observed, d = Promise.withResolvers();
i.next = () => ({ value: d.promise, done });
i.throw = i.next;
i.return = () => {
  n++;
  return i.next();
};
