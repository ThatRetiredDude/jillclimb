const trap = new Proxy(grant, {});
const guarded = new Proxy(() => 0, { apply: trap });
trap;
