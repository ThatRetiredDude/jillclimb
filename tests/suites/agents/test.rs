//! Cross-agent controls for the Test262 host through public jillclimb.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::time::Duration;

use jillclimb::{
    CompileError, CompileOptions, ExecutionError, Fault, Policy, Pristine, Realm, ValueHandle,
    compile,
};
use jillclimb_host::{Deadline, Local, conformance_policy, run};
use jillclimb_services::{AgentError, AgentGrant, Services, ShellGrant, Signal, with_agents};

const AGENTS: AgentGrant = AgentGrant::Concurrent { can_block: true };

fn test(source: &str) -> Result<ValueHandle, AgentError> {
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |services, realm, _| {
            let result = services
                .execute(realm, &program)
                .map_err(AgentError::Execution)?;
            services.drain(realm).map_err(AgentError::Execution)?;
            Ok(result)
        },
    )?
}

/// Each thread races on one block. Preexisting views see changes made by
/// the worker, whose script cannot observe the parent's globals.
#[test]
fn concurrent_updates() {
    let result = test(include_str!("cases/concurrent_updates.js"));
    assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
}

/// Both broadcasts share live bytes across growth. A worker acknowledges
/// each before the parent proceeds, and receives exact signed `BigInt` tags.
#[test]
fn repeated_broadcast() {
    let result = test(include_str!("cases/repeated_broadcast.js"));
    assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
}

/// A report performs guest string conversion once, preserves exact UTF-16
/// and cannot inject source. Empty messages and an empty queue differ.
#[test]
fn reports_and_clock() {
    let result = test(include_str!("cases/reports_and_clock.js"));
    assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
}

/// Joining catches worker syntax errors, early exit, and exceptions even
/// after leaving. A later request gets a fresh empty queue.
#[test]
fn negative_controls() {
    assert!(matches!(
        test(include_str!("cases/negative_controls.js")),
        Err(AgentError::Compilation(_))
    ));
    assert!(matches!(
        test(include_str!("cases/negative_controls_2.js")),
        Err(AgentError::MissingLeave)
    ));
    assert!(matches!(
        test(include_str!("cases/negative_controls_3.js")),
        Err(AgentError::Execution(ExecutionError::Exception(_)))
    ));
    assert!(matches!(
        test(include_str!("cases/negative_controls_4.js")),
        Err(AgentError::MissingBroadcast)
    ));
    assert_eq!(
        test(include_str!("cases/negative_controls_5.js")).unwrap(),
        ValueHandle::Boolean(true)
    );
}

/// Async callbacks must fulfill. Leaving and reporting early cannot hide a
/// rejection or a promise that never settles.
#[test]
fn async_completion() {
    for body in [
        include_str!("cases/async_completion.js"),
        include_str!("cases/async_completion_2.js"),
        include_str!("cases/async_completion_3.js"),
    ] {
        let source = format!(include_str!("cases/async_completion.js.in"), body = body);
        let result = test(&source);
        if body.contains("throw") {
            assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
        } else if body.contains("Promise") {
            assert!(
                matches!(result, Err(AgentError::MissingCompletion)),
                "{result:?}"
            );
        } else {
            assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
        }
    }
}

/// The host refuses excess work, malformed source, and wrong buffer brands
/// outside guest exception handling.
#[test]
fn bounded_services() {
    for source in [
        include_str!("cases/bounded_services.js"),
        include_str!("cases/bounded_services_2.js"),
        include_str!("cases/bounded_services_3.js"),
    ] {
        let result = test(&format!(
            include_str!("cases/bounded_services.js.in"),
            source = source
        ));
        assert!(matches!(result, Err(AgentError::Limit)), "{result:?}");
    }
    assert!(matches!(
        test(include_str!("cases/bounded_services_4.js")),
        Err(AgentError::InvalidSource)
    ));
    assert!(matches!(
        test(include_str!("cases/bounded_services_5.js")),
        Err(AgentError::Protocol)
    ));
}

/// The original Atomics helper can opt into host timers. Equal delays use
/// FIFO order and jobs drain between callbacks. Each timer must retain its
/// own reference through collection even if two timers share a callback.
#[test]
fn scheduled_jobs() {
    let policy = Policy::default();
    let outcome = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |services, realm, _| {
            let execute = |source: &str| {
                let code =
                    run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
                services.execute(realm, &code).unwrap()
            };
            execute(include_str!("cases/scheduled_jobs.js"));
            services.drain(realm).unwrap();
            services.drain(realm).unwrap();
            execute(include_str!("cases/scheduled_jobs_2.js"))
        },
    );
    assert_eq!(outcome.unwrap(), ValueHandle::Boolean(true));
    assert!(matches!(
        test(include_str!("cases/scheduled_jobs_3.js")),
        Err(AgentError::Execution(ExecutionError::Exception(_)))
    ));
    assert!(matches!(
        test(include_str!("cases/scheduled_jobs_4.js")),
        Err(AgentError::Limit)
    ));
}

/// A rejected promise from another realm cannot hide behind an instanceof
/// check or a replaced then property.
#[test]
fn foreign_promise_rejection() {
    let result = test(include_str!("cases/foreign_promise_rejection.js"));
    assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
}

/// A parent in a suspended service cannot outlive its deadline. Dropping
/// its pending work also stops and joins workers waiting for a broadcast.
#[test]
fn suspended_agent_deadline() {
    let policy = Policy::default();
    let source = include_str!("cases/suspended_agent_deadline.js");
    let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let result = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_millis(300)),
        |services, realm, _| services.execute(realm, &code),
    );
    assert!(matches!(result, Err(AgentError::Timeout)), "{result:?}");
    assert_eq!(
        test(include_str!("cases/suspended_agent_deadline_2.js")).unwrap(),
        ValueHandle::Boolean(true)
    );
}

/// Altering a promise's prototype does not remove its internal brand.
#[test]
fn hidden_pending_promise() {
    let result = test(include_str!("cases/hidden_pending_promise.js"));
    assert!(matches!(result, Err(AgentError::MissingCompletion)));
}

/// A real worker receives notifications through the common monitor.
/// Sending before it enqueues cannot manufacture an "ok" completion.
#[test]
fn synchronous_notification() {
    let result = test(include_str!("cases/synchronous_notification.js"));
    assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
}

/// An async waiter in a child can wake from a different-width view.
/// Only the matching byte offset consumes the pending waiter.
#[test]
fn asynchronous_notification() {
    let result = test(include_str!("cases/asynchronous_notification.js"));
    assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
}

/// Bound the requesting native stack while it installs a worker, suspends
/// hundreds of guest frames and dispatches a callback through the job loop.
#[test]
fn bounded_request_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let result = test(include_str!("cases/bounded_request_stack.js"));
            assert_eq!(result.unwrap(), ValueHandle::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A worker can return a promise directly without a broadcast. Reporting
/// and leaving before a later failure or stall cannot suppress it.
#[test]
fn worker_script_completion() {
    let result = |end| {
        test(&format!(
            include_str!("cases/worker_script_completion.js.in"),
            end = end
        ))
    };
    assert_eq!(
        result(include_str!("cases/worker_script_completion.js")).unwrap(),
        ValueHandle::Boolean(true)
    );
    assert!(matches!(
        result(include_str!("cases/worker_script_completion_2.js")),
        Err(AgentError::Rejected)
    ));
    assert!(matches!(
        result(include_str!("cases/worker_script_completion_3.js")),
        Err(AgentError::MissingCompletion)
    ));
}

/// A worker cannot mask a detached rejection by leaving with a primitive
/// result. Jobs that handle the rejection before termination still count.
#[test]
fn detached_worker_scripts() {
    let worker = |source: &str| {
        test(&format!(
            include_str!("cases/detached_worker_scripts.js.in"),
            source = source
        ))
    };
    for source in [
        include_str!("cases/detached_worker_scripts.js"),
        include_str!("cases/detached_worker_scripts_2.js"),
        include_str!("cases/detached_worker_scripts_3.js"),
        include_str!("cases/detached_worker_scripts_4.js"),
        include_str!("cases/detached_worker_scripts_5.js"),
    ] {
        assert!(matches!(
            worker(source),
            Err(AgentError::UnhandledRejection)
        ));
    }
    for source in [
        include_str!("cases/detached_worker_scripts_6.js"),
        include_str!("cases/detached_worker_scripts_7.js"),
        include_str!("cases/detached_worker_scripts_8.js"),
    ] {
        assert_eq!(worker(source).unwrap(), ValueHandle::Boolean(true));
    }
}

/// Async callback fulfillment alone cannot hide a failing job after
/// the last report, even if the parent already threw an expected error.
#[test]
fn detached_after_report() {
    let result = test(include_str!("cases/detached_after_report.js"));
    assert!(matches!(result, Err(AgentError::UnhandledRejection)));
}

/// A worker's successful completion signal cannot complete the parent.
/// Leaving before a failed signal or duplicate cannot hide either error.
#[test]
fn worker_signals_stay_local() {
    let policy = Policy::default();
    let source = include_str!("cases/worker_signals_stay_local.js");
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let signal = with_agents(
        &policy,
        AGENTS,
        Deadline::new(Duration::from_secs(5)),
        |host, realm, _| {
            assert_eq!(
                host.execute(realm, &program).unwrap(),
                ValueHandle::Boolean(true)
            );
            host.drain(realm).unwrap();
            host.signal()
        },
    )
    .unwrap();
    assert!(matches!(signal, Signal::Pending));

    for final_signal in ["Test262:AsyncTestComplete", "Test262:AsyncTestFailure:late"] {
        let source = format!(
            include_str!("cases/worker_signals_stay_local.js.in"),
            final_signal = final_signal
        );
        let result = test(&source);
        assert!(matches!(result, Err(AgentError::Rejected)), "{result:?}");
    }
}

/// Overlapping requests can register waiters at the same offset. A notification
/// and detached failure in one must leave the other's waiter and bytes intact.
#[test]
fn overlapping_requests_keep_waiters_and_faults_separate() {
    let policy = Policy::default();
    let script =
        |source: &str| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let begin = script(include_str!(
        "cases/overlapping_requests_keep_waiters_and_faults_separate.js"
    ));
    let fail = script(include_str!(
        "cases/overlapping_requests_keep_waiters_and_faults_separate_2.js"
    ));
    let finish = script(include_str!(
        "cases/overlapping_requests_keep_waiters_and_faults_separate_3.js"
    ));
    let ready = ValueHandle::Boolean(true);
    let timeout = Duration::from_secs(5);
    let (failed, answer) = with_agents(
        &policy,
        AGENTS,
        Deadline::new(timeout),
        |services, realm, _| {
            assert_eq!(services.execute(realm, &begin).unwrap(), ready);
            // Both workers have registered before either can receive a notification.
            let failed = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        with_agents(
                            &policy,
                            AGENTS,
                            Deadline::new(timeout),
                            |other, second, _| {
                                assert_eq!(other.execute(second, &begin).unwrap(), ready);
                                other.execute(second, &fail)
                            },
                        )
                    })
                    .join()
                    .unwrap()
            });
            (failed, services.execute(realm, &finish))
        },
    )
    .unwrap();
    assert!(
        matches!(failed, Err(AgentError::UnhandledRejection)),
        "{failed:?}"
    );
    assert_eq!(answer.unwrap(), ready);
}

/// Unlimited fuel must not prevent the host from interrupting a loop
/// or a detached job. Later requests share only the pristine template.
#[test]
fn request_deadlines() {
    let policy = conformance_policy();
    let options = CompileOptions::default();
    let template = run(Pristine::new(&Services::default(), &policy)).unwrap();
    let expired = Services::new(Deadline::new(Duration::ZERO));
    assert!(matches!(
        run(compile(
            &expired,
            include_str!("cases/request_deadlines.raw.js"),
            options,
            &policy
        )),
        Err(CompileError::Fault(Fault::Cancelled))
    ));
    for source in [
        include_str!("cases/request_deadlines_2.js"),
        include_str!("cases/request_deadlines_3.js"),
    ] {
        let code = run(compile(&Local, source, options, &policy)).unwrap();
        let services = Services::new(Deadline::new(Duration::from_millis(100)));
        let realm = Realm::from_template(&services, &policy, &template);
        let result = services
            .execute(&realm, &code)
            .and_then(|_| services.drain(&realm));
        assert!(matches!(
            result,
            Err(ExecutionError::Fault(Fault::Cancelled))
        ));
        assert!(services.deadline().expired());
    }
    let services = Services::default();
    let realm = Realm::from_template(&services, &policy, &template);
    let code = run(compile(
        &services,
        include_str!("cases/request_deadlines_4.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(
        services.execute(&realm, &code).unwrap(),
        ValueHandle::Number(42.0)
    );
    assert_eq!(services.deadline().remaining(), None);
}

/// Resetting a shell timer restores the original deadline, if any.
#[test]
fn guest_timers() {
    let policy = conformance_policy();
    let options = CompileOptions::default();
    for timeout in [None, Some(Duration::from_secs(60))] {
        let services = Services::new(timeout.map_or_else(Deadline::default, Deadline::new));
        let realm = Realm::new(&services, &policy);
        run(services.install_shell(&realm, ShellGrant::Timeout)).unwrap();
        let eval = |source| {
            let code = run(compile(&services, source, options, &policy)).unwrap();
            services.execute(&realm, &code).unwrap()
        };
        assert_eq!(
            eval(include_str!("cases/guest_timers.js")),
            ValueHandle::Number(120.0)
        );
        let remaining = services.deadline().remaining().unwrap();
        assert!(remaining <= timeout.unwrap_or(Duration::from_secs(120)));
        assert_eq!(
            eval(include_str!("cases/guest_timers_2.js")),
            ValueHandle::Number(-1.0)
        );
        assert_eq!(services.deadline().remaining().is_some(), timeout.is_some());
    }
}

/// A deadline that expires before realm setup is still an agent timeout.
#[test]
fn expired_agent_setup() {
    let result = with_agents(
        &conformance_policy(),
        AgentGrant::BlockingOnly,
        Deadline::new(Duration::ZERO),
        |_, _, _| (),
    );
    assert!(matches!(result, Err(AgentError::Timeout)), "{result:?}");
}

/// A suspended agent cannot outlive its request or supply a guest error
/// to an awaiting negative test.
#[test]
fn blocked_agent_deadline() {
    let policy = conformance_policy();
    let code = run(compile(
        &Local,
        include_str!("cases/blocked_agent_deadline.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let deadline = Deadline::new(Duration::from_millis(100));
    let result = with_agents(
        &policy,
        AgentGrant::BlockingOnly,
        deadline,
        |services, realm, _| services.execute(realm, &code),
    );
    assert!(matches!(result, Err(AgentError::Timeout)));
    assert!(deadline.expired());
}
