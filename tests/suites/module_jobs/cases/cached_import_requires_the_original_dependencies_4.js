let effects = 0, a, b;
const load = () => import("dep");
load().then(m => a = m);
