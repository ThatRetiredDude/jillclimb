(module
  (type $a (array (mut exnref)))
  (type $box (struct (field exnref)))
  (tag (export "wrap") (param (ref $a)))
  (global (export "box") (mut (ref null $box))
    (ref.null $box)))
