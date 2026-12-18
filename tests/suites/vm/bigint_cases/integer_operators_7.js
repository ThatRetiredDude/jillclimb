const tie = 1n - (1n << 54n), rounded = Number(tie);
rounded === -18014398509481984 && tie > rounded && rounded < tie
  && tie != rounded;
