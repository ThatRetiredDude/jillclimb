let make=key=>class {
            #\u0078=key;
            ['#x']='public';
            static has(o){return #x in o}
            read(o=this){return o.#x}
            increment(){return ++this.#x}
        };
        let A=make(1), B=make(10), a=new A, b=new B;
        let wrong=0;
        try { a.read(b) } catch(e){ if(e.name==='TypeError') wrong++ }
        try { A.has(1) } catch(e){ if(e.name==='TypeError') wrong++ }
        wrong===2 && a.increment()===2 && a.read()===2 && b.read()===10 &&
          A.has(a) && !A.has(b) && B.has(b) && !B.has(a) &&
          !A.has(Object.create(a)) && !A.has({'#x':1}) && a['#x']==='public'