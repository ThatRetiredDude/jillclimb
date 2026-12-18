// RUN: %hermes %s | %FileCheck --match-full-lines %s
// CHECK: ok 12
print('ok', 12);