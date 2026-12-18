let alias = record;
Promise.resolve(3).then(alias).then(n => alias(n));
alias;
