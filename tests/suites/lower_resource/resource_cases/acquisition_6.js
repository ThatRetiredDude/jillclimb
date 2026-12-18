let r = new Intl.Segmenter().segment("abcd")[Symbol.iterator]();
r[Symbol.dispose] = r.next;
{
  using a = r, b = r;
  r[Symbol.dispose] = null;
}
r.next().value.index;
