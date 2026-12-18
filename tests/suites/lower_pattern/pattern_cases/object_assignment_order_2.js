let n = 0, dst = {}, o = {};
let r = ({ [++n]: dst[++n] = ++n } = o);
r === o ? dst[2] : 0;
