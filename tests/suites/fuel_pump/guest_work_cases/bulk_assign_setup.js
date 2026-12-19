const n = 128;
let chain = null;
for (let i = 0; i < n; ++i) chain = Object.create(chain);
const target = Object.create(chain);
const source = {};
for (let i = 0; i < n; ++i) source[i] = i;
