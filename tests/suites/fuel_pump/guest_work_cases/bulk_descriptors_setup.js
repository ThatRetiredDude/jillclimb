const n = 128;
let chain = null;
for (let i = 0; i < n; ++i) chain = Object.create(chain);
const descriptor = Object.create(chain);
descriptor.value = 17;
const descriptors = {};
for (let i = 0; i < n; ++i) descriptors[i] = descriptor;
