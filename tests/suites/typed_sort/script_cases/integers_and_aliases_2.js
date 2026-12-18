var a = new BigUint64Array([-1n, 0n]);
a.sort().at(1) === 18446744073709551615n && a.at(0) === 0n;
