let xs={ [Symbol.iterator](){ return this },
             next(){return {get value(){throw 19}}} };
         try{for(f() of xs);}catch(e){e===19}