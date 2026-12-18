const target = () => {}, outer = target.bind(null);
const proto = {}, item = Object.create(proto);
let chain = { prototype: proto };
for (let i = 0; i < 4224; ++i) chain = Object.create(chain);
Object.setPrototypeOf(target, chain);
