r.exec("Object.prototype.test = 1");
!("test" in {}) && "test" in g;
