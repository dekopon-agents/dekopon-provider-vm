#![doc = "Built-component Stop declarations: a command left running names its cancel, a finished read ends it."]

use dekopon_broker_host::{LeftWork, WorkPhase};
use dekopon_provider_sdk::provider::{Header, Request, Response};
use dekopon_provider_sdk_testkit::{Harness, HttpScript};
use dekopon_vm_provider::Vm;
use serde_json::{Value, json};

fn component() -> std::path::PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("built component")
        .into()
}

fn json_response(status: u16, body: &Value) -> Response {
    Response {
        status,
        headers: vec![Header::text("content-type", "application/json").unwrap()],
        body: serde_json::to_vec(body).unwrap(),
    }
}

/// The guest's exact JSON bytes; this test build's `serde_json` keeps insertion order.
fn post(uri: &str, body: &str) -> Request {
    let mut request = Request::new("POST", uri).unwrap();
    request.body = body.into();
    request
        .headers
        .push(Header::text("content-type", "application/json").unwrap());
    request
}

fn cancel(phase: WorkPhase, job: &str) -> LeftWork {
    LeftWork {
        phase,
        capability: "vm.job.cancel".parse().unwrap(),
        input: json!({"jobId": job}),
    }
}

/// Runs `sleep 600` through the built component; vm-runner answers the exec with `answer`.
fn exec(status: u16, answer: &Value) -> Vec<LeftWork> {
    let run = Harness::<Vm>::get(component()).http_sequence(
        "vm-runner.example.test",
        [
            (
                post("/v1/sessions", r#"{"name":"default","profile":"travel"}"#),
                json_response(201, &json!({"sessionId":"session-1"})),
            ),
            (
                post(
                    "/v1/sessions/session-1/exec",
                    r#"{"argv":["sleep","600"],"deadlineMs":25000}"#,
                ),
                json_response(status, answer),
            ),
        ],
    );
    let base = run.origin().unwrap().to_owned();
    let output = run
        .settings(json!({"baseUrl": base}))
        .call(
            "vm.exec",
            json!({"profile":"travel","name":"default","argv":["sleep","600"],"deadlineMs":25000}),
        )
        .unwrap();
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        *answer
    );
    output.left_work
}

/// Reads job-7 through the built component; vm-runner answers with `answer`.
fn read(status: u16, answer: &Value) -> Vec<LeftWork> {
    let run = Harness::<Vm>::get(component()).http(HttpScript::new(
        "localhost",
        "GET",
        json_response(status, answer),
    ));
    let base = run.origin().unwrap().to_owned();
    let output = run
        .settings(json!({"baseUrl": base}))
        .call("vm.job.get", json!({"jobId":"job-7"}))
        .unwrap();
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        output.http_request.unwrap().uri,
        format!("{base}/v1/jobs/job-7")
    );
    output.left_work
}

#[test]
fn a_command_answered_with_a_job_id_is_declared_for_stop_with_its_cancel() {
    assert_eq!(
        exec(202, &json!({"outcome":"unknown","jobId":"job-7"})),
        [cancel(WorkPhase::Started, "job-7")]
    );
}

#[test]
fn a_command_that_finished_in_the_call_leaves_nothing_for_stop() {
    assert_eq!(
        exec(
            200,
            &json!({"outcome":"executed","exitCode":0,"stdout":"","stderr":"","truncated":false})
        ),
        []
    );
}

#[test]
fn a_read_that_finds_the_job_finished_declares_it_ended() {
    for finished in [
        json!({"outcome":"executed","exitCode":0,"stdout":"done","stderr":"","truncated":false}),
        json!({"outcome":"not_executed","reason":"unknown"}),
    ] {
        assert_eq!(read(200, &finished), [cancel(WorkPhase::Ended, "job-7")]);
    }
}

#[test]
fn a_read_that_finds_the_job_running_declares_nothing() {
    assert_eq!(read(200, &json!({"state":"running"})), []);
}
