let it = new Intl.Segmenter().segment("abcde")[Symbol.iterator]();
it.return = it.next;
