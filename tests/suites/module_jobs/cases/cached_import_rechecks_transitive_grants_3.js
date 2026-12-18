let a, failed;
const load = () => import("dep");
load().then(m => a = m);
