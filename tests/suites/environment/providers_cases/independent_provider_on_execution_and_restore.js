let f = [];
for (let i = 0; i < 3; ++i) f[i] = () => ++i;
let alias = f[2];
alias();
