(module
  (type $l (struct))
  (type $n (struct (field (ref $l))))
  (type $r
    (struct
      (field (ref $l)) (field (ref $n))))
  (global $r (ref $r)
    (struct.new $r
      (struct.new $l)
      (struct.new $n
        (struct.new $l))))
  (func (export "same") (result i32)
    (ref.eq
      (struct.get $r 0
        (global.get $r))
      (struct.get $n 0
        (struct.get $r 1
          (global.get $r))))))
