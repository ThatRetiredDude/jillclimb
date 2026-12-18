class C {
            #f=function(){return this};
            run() {
                if ((this?.#f)() !== this || (0, this?.#f)() !== undefined) return 0;
                let n=0;
                try { (null?.#f)(++n); } catch(e) { if (e instanceof TypeError) n+=2; }
                return n;
            }
        } new C().run()