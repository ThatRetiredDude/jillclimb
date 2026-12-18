(module
  (type $a (array i32))
  (func
    unreachable
    array.new_fixed $a 4294967295
    drop))
