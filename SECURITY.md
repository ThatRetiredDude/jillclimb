# Interpreter threat model

jillclimb runs untrusted JavaScript and WebAssembly in the host process. This
model covers the compilers, runtimes, shared libraries and extensions, including
the JavaScript–WebAssembly bridge.

The guest controls its JavaScript and WebAssembly source, WebAssembly binaries,
values and callbacks. It can shape the state the host saves in an authentic
snapshot. The host controls the interpreter source and binaries, grants access
to services and data, and sets resource limits.

## Isolation boundaries

Prioritize unauthorized access to the host or to an independent interpreter
instance or WebAssembly store. Mutually untrusted instances may run concurrently
in one process or successively on the same thread. The host can explicitly grant
them access to shared resources.

[Secondary JavaScript realms](jillclimb/runtime/realm_permission/lib.rs) share
an instance's heap, services, jobs and budget. A second global alone provides no
tenant isolation. For a finding within one instance, identify the specific
guarantee violated, such as the privacy of a lexical binding.

## In scope

Report interpreter defects that let a guest do any of the following.

- Read or change private data through an unauthorized operation, including
  disclosure through a return value or an exception.
- Forge an identity, bypass an authorization check or use a capability the host
  withheld or revoked.
- Corrupt interpreter state or crash the host process.
- Read another instance's private fuel balance, steal or create credits, spend
  the same credits twice, evade charges or bypass a configured limit.
- Cause denial of service through algorithmic amplification, failure to yield or
  failure to honor cancellation.

## Capability revocation

Revocation takes effect as specified by the capability's API contract. A
JavaScript proxy, wrapper or handle may remain reachable and callable after
revocation. If the protected operation is denied without exposing data or
causing a protected effect, the surviving reference does not establish a bypass.

For a bypass claim, identify when revocation took effect and show that the guest
could still perform an operation the contract forbids. An error returned after
unauthorized I/O does not undo that effect.

## Side channels

jillclimb does not guarantee constant-time execution or confidentiality of
resource consumption. Inferences based solely on execution time, fuel costs,
refill requests, scheduling order or job progress are out of scope, even when
repeatable.

Same-process microarchitectural side channels are out of scope. These include
disclosure through CPU caches, branch prediction or speculative execution. This
applies to both guest and host data. Hosts that need to protect secrets against
these attacks must keep them outside the guest process.

An independent violation of memory safety, instance isolation or authorization
remains in scope. Using a credential learned through an excluded channel does
not by itself demonstrate an authorization bypass.

## Resource exhaustion

[Fuel is cooperative](lib/runtime/fuel_pump/lib.rs). Synchronous work may
continue until the next suspension point. Hosts enforce wall-clock deadlines
separately. Save and restore must preserve spent fuel without charging the guest
for snapshot processing.

During guest execution, the interpreter meters its work on guest data even when
a host extension requests it. For example, property lookup and key enumeration
use the active fuel budget. The host must separately bound the work its callback
does with the results.

A performance issue is out of scope unless it creates a plausible denial of
service or violates an explicit resource bound. Quantify algorithmic
amplification, including work before the next suspension and work during save or
restore. Report the following where applicable.

- Input size, preparation cost, fuel granted and spent, and memory limits.
- Host CPU time, peak memory, longest uninterrupted poll and cancellation
  latency.
- A comparison workload, how costs scale with input size, and the effect on
  other work or host availability.

An order-of-magnitude increase with substantial host impact warrants review.
Unbounded or superlinear work under bounded credit can warrant high severity.
Nontermination, ineffective cancellation or a hard limit bypass can warrant high
or critical severity. No fixed ratio determines severity. A small pricing
discrepancy alone is out of scope. Even a small breach of a hard limit is in
scope.

## Host assumptions and severity

A compliant host follows documented API contracts, authenticates bytecode
caches, snapshots and associated binding metadata, and authenticates paired
interpreter state together. It independently authorizes grants on restore and
bounds its own services. Enabling a supported optional capability does not lower
the severity ceiling.

| Host behavior required for exploitation                                                                            | Maximum severity |
| ------------------------------------------------------------------------------------------------------------------ | ---------------- |
| Complies with all documented contracts                                                                             | Critical         |
| Makes a plausible integration mistake that an interpreter defect amplifies                                         | High             |
| Violates an explicit trusted-input precondition, deliberately exposes privileged internals or behaves unreasonably | Out of scope     |
| Causes the issue entirely through host policy or implementation                                                    | Out of scope     |

These are ceilings. Rate each finding by demonstrated impact and exploitability.
Shell and demo policy, output and log quotas, and the cost of a host-selected
import resolver are out of scope.

## Evidence for an escape

Identify the interpreter defect, revision, public entry point, initial guest
grants and boundary crossed. Describe any required host behavior, build,
hardware or scheduling conditions. Show what the guest can observe or do.

Native instrumentation may verify an effect. If a harness supplies private
service access, an address, an index, a secret or an observation unavailable to
the guest, identify the missing step and mark guest exploitability unconfirmed.

For disclosure, distinguish partial information from full secret recovery. For
forgery, show how the guest submits the forgery, which checks accept it and what
authority the guest gains. Where possible, include a control that removes the
suspected defect or withholds the grant.
