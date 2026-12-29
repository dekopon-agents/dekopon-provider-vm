//! Every form of `ssh` and `scp` as an agent runs it: through the built component and a broker set
//! up from `examples/`, which adds the login, to a stub of the runner.

mod support;

use dekopon_core::base64::{Engine as _, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{
    io::Read,
    net::TcpListener,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use support::{
    Answer, BRIEF, BUYER, ExampleMap, FENCED, Lab, Ran, SELLER, TestResult, UNGRANTED, executed,
    login_token, refused,
};

const BUDGET: &str =
    r#"{"memoryMiB":2304,"memoryInUseMiB":1152,"sessionsInUse":1,"maxSessions":2}"#;

fn budget() -> serde_json::Result<Value> {
    serde_json::from_str(BUDGET)
}

/// A lab whose runner gives every request the same answer.
async fn answering(status: u16, body: Value) -> TestResult<Lab> {
    Lab::new(move |_| Ok(Answer::json(status, body.clone()))).await
}

/// A lab whose runner gives the answer last put in the slot. Loading the component is the slow part
/// of a test, so one that goes through many answers does it once.
async fn changing() -> TestResult<(Lab, Arc<Mutex<(u16, Value)>>)> {
    let slot = Arc::new(Mutex::new((500, Value::Null)));
    let answers = Arc::clone(&slot);
    let lab = Lab::new(move |_| {
        let (status, body) = answers.lock().map_err(|e| e.to_string())?.clone();
        Ok(Answer::json(status, body))
    })
    .await?;
    Ok((lab, slot))
}

/// The runner's answer when a login is missing or did not sign the VM in.
fn unmet(preconditions: Value) -> Value {
    json!({"outcome":"not_executed","reason":"precondition_failed","preconditions":preconditions})
}

async fn serving(bytes: &'static [u8]) -> TestResult<Lab> {
    Lab::new(move |_| Ok(Answer::file(bytes))).await
}

/// `stderr` is without the newline that the SDK ends every failure's with.
fn assert_ran(ran: &Ran, status: u8, stdout: &str, stderr: &str) {
    let stderr = format!("{stderr}{}", if status == 0 { "" } else { "\n" });
    assert_eq!(
        (ran.status, ran.stdout.as_str(), ran.stderr.as_str()),
        (status, stdout, stderr.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_forms_an_agent_uses_work_one_after_another() -> TestResult {
    let picture = b"\x89PNG\r\n\x1a\nhome";
    let clip = [0_u8, 0, 0, 24, 102, 116, 121, 112, 0xff, 0xfe];
    let lab = Lab::new(move |seen| {
        Ok(match seen.line().as_str() {
            "POST /runner/v1/sessions/qa.buyer/exec" => {
                Answer::json(200, executed(0, "opened Example\n", ""))
            }
            "PUT /runner/v1/sessions/qa.buyer/files?path=cart.csv" => Answer::empty(),
            "GET /runner/v1/sessions/qa.buyer/files?path=/artifacts/checkout.mp4" => {
                Answer::file(&clip)
            }
            "GET /runner/v1/sessions/qa.buyer/files?path=/artifacts/home.png" => {
                Answer::file(picture)
            }
            "GET /runner/v1/sessions" => Answer::json(
                200,
                json!({
                    "sessions": [{
                        "sessionId": "s-1", "name": "buyer", "profile": "qa", "state": "ready",
                        "memoryMiB": 1152, "diskMiB": 4096, "diskUsedMiB": 310, "ageSeconds": 900,
                        "idleSeconds": 720, "endsInSeconds": 1080
                    }],
                    "budget": budget()?,
                    "profiles": [{"name":"qa","opens":[],"takes":[],"memoryMiB":1152}]
                }),
            ),
            "POST /runner/v1/sessions/qa.buyer/stop" | "DELETE /runner/v1/sessions/qa.buyer" => {
                Answer::empty()
            }
            other => return Err(format!("the runner has no {other}").into()),
        })
    })
    .await?
    .chat("image/png", b"another")
    .chat("image/png", b"another")
    .chat("text/csv", b"sku,count\nA1,2\n");

    let ran = lab
        .run("ssh qa/buyer -- browse open https://site.example")
        .await?;
    assert_ran(&ran, 0, "opened Example\n", "");
    let ran = lab.run("scp chat-asset:3 qa/buyer:cart.csv").await?;
    assert_ran(&ran, 0, "copied chat-asset:3 to qa/buyer:cart.csv\n", "");
    let ran = lab.run("scp qa/buyer:/artifacts/checkout.mp4 .").await?;
    assert_ran(
        &ran,
        0,
        "copied qa/buyer:/artifacts/checkout.mp4 to checkout.mp4, 10 bytes\n",
        "",
    );
    assert!(ran.attached.is_empty());
    let ran = lab.run("scp qa/buyer:/artifacts/home.png").await?;
    assert_ran(
        &ran,
        0,
        "attached home.png for the chat: image/png, 12 bytes; `asset send` sends it\n",
        "",
    );
    assert_eq!(ran.attached, [("image/png".into(), picture.to_vec())]);
    let ran = lab.run("ssh --list").await?;
    assert_ran(
        &ran,
        0,
        "\
VM        STATE  MEMORY    DISK             IDLE    ENDS IF UNUSED
qa/buyer  ready  1152 MiB  310 of 4096 MiB  12 min  in 18 min

You run 1 of 2 VMs.
This machine's VMs, everyone's together, use 1152 of 2304 MiB; 1152 MiB is free.

VMs you can ask for:
  qa  1152 MiB  opens no site
If a rule refuses a start, that is final: this person or this chat isn't allowed that VM. Say so, and don't try another name.
",
        "",
    );
    let ran = lab.run("ssh --stop qa/buyer").await?;
    assert_ran(
        &ran,
        0,
        "qa/buyer is stopped and its files are kept. Its next command starts it again.\n",
        "",
    );
    let ran = lab.run("ssh --close qa/buyer").await?;
    assert_ran(
        &ran,
        0,
        "qa/buyer is closed and its files are deleted.\n",
        "",
    );

    {
        let seen = lab.seen.lock().unwrap();
        assert_eq!(seen.len(), 7, "one request for each command line");
        assert_eq!(
            seen[0].json()?,
            json!({"argv": ["browse", "open", "https://site.example"], "deadlineMs": 240_000})
        );
        assert_eq!(seen[1].body, b"sku,count\nA1,2\n");
        assert!(seen.iter().all(|seen| !seen.head.contains("drn:")));
    }

    // The clip is in the workspace: it goes back in from there, byte for byte.
    let ran = lab.run("scp ./checkout.mp4 qa/buyer:cart.csv").await?;
    assert_ran(&ran, 0, "copied ./checkout.mp4 to qa/buyer:cart.csv\n", "");
    assert_eq!(lab.seen.lock().unwrap()[7].body, clip);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn each_word_prints_its_page_and_a_mistake_starts_nothing() -> TestResult {
    let lab = answering(200, json!({})).await?;
    for (line, first) in [
        ("ssh --help", "ssh: run commands in your own small VMs"),
        ("scp --help", "scp: copy one file into or out of a VM."),
    ] {
        let ran = lab.run(line).await?;
        assert_eq!((ran.status, ran.stderr.as_str()), (0, ""));
        assert!(ran.stdout.starts_with(first), "{}", ran.stdout);
    }
    let ran = lab.run("ssh --job job-1").await?;
    assert_eq!(ran.status, 2);
    assert!(
        ran.stderr
            .starts_with("ssh: there is no option --job\nusage: ")
    );
    assert!(lab.lines()?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn scp_help_and_the_vm_skill_show_how_to_send_an_attachment() -> TestResult {
    let lab = answering(200, json!({})).await?;
    let help = lab.run("scp --help").await?;
    assert_ran(&lab.run("scp -h").await?, 0, &help.stdout, "");
    for (name, text) in [
        ("scp --help", help.stdout.as_str()),
        ("vm", include_str!("../skills/vm/SKILL.md")),
    ] {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for told in [
            "`asset send chat-asset:7`",
            "Attaching a file does not send it.",
            "the reference returned with the attachment as an unquoted word",
            "Sending needs separate permission. If refused, say so and stop.",
        ] {
            assert!(text.contains(told), "{name}: {told}");
        }
    }
    Ok(())
}

/// Hanging up ends a command, so nothing is left for Dekopon's Stop to end.
#[test]
fn the_component_leaves_no_work_behind_to_report() -> TestResult {
    let component = std::fs::read(support::component()?).unwrap();
    let imports = |name: &[u8]| component.windows(name.len()).any(|part| part == name);
    assert!(imports(b"dekopon:http/client"));
    assert!(!imports(b"dekopon:stop"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vm_named_by_its_profile_alone_is_the_runners_default() -> TestResult {
    let lab = answering(200, executed(0, "", "")).await?;
    lab.run("ssh qa -- true").await?;
    lab.run("ssh --timeout 5 --secret drn:secret:vm/blue qa/default -- true")
        .await?;
    assert_eq!(
        lab.lines()?,
        ["POST /runner/v1/sessions/qa.default/exec"; 2]
    );
    assert_eq!(
        lab.seen.lock().unwrap()[1].json()?,
        json!({"argv": ["true"], "deadlineMs": 5_000})
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_ends_as_it_ended_in_the_vm() -> TestResult {
    let ended = |exit_code: i32, stdout: &str, stderr: &str, truncated: bool, timed_out: bool| json!({"outcome":"executed","exitCode":exit_code,"stdout":stdout,"stderr":stderr,"truncated":truncated,"timedOut":timed_out});
    let (lab, slot) = changing().await?;
    for (answer, status, stdout, stderr) in [
        (
            ended(0, "out", "warning\n", false, false),
            0,
            "out",
            "warning\n",
        ),
        (ended(3, "out\n", "bad\n", false, false), 3, "out\n", "bad"),
        (ended(255, "", "", false, false), 255, "", ""),
        (
            ended(-9, "half", "", false, false),
            137,
            "half",
            "ssh: signal 9 ended the command",
        ),
        (
            ended(-9, "half", "", false, true),
            124,
            "half",
            "ssh: the 240 s time limit ended the command; for longer work: ssh qa/buyer -- sh -c 'setsid -f COMMAND > LOG 2>&1', then read LOG",
        ),
        (
            ended(0, "much", "", true, false),
            0,
            "much",
            "ssh: the output was cut at 64 KiB; write it to a file and copy that out with `scp qa/buyer:FILE .`\n",
        ),
        (
            ended(4_096, "", "", false, false),
            255,
            "",
            "ssh: the runner gave an exit code of 4096",
        ),
    ] {
        *slot.lock().unwrap() = (200, answer);
        let ran = lab.run("ssh qa/buyer -- work").await?;
        assert_ran(&ran, status, stdout, stderr);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_stderr_keeps_its_end_and_says_how_to_get_the_rest() -> TestResult {
    let stderr = format!("{}é the cause\n", "noise\n".repeat(400));
    let (lab, slot) = changing().await?;
    for code in [0, 2] {
        *slot.lock().unwrap() = (200, executed(code, "", &stderr));
        let ran = lab.run("ssh qa -- make").await?;
        assert_eq!(i32::from(ran.status), code);
        assert!(ran.stderr.starts_with(
            "ssh: stderr had 2413 bytes and this is the end of it; for all of it on stdout: ssh qa -- sh -c 'COMMAND 2>&1'\n"
        ), "{}", ran.stderr);
        assert!(ran.stderr.trim_end().ends_with("noise\né the cause"));
        assert!(ran.stderr.len() <= 1_024);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_for_room_names_the_callers_vms_and_exits_75() -> TestResult {
    let message = "This machine's VMs may use 2304 MiB and 2304 are in use; this one needs 1152. Yours: travel.buyer, idle 12 min; travel.default, idle 3 min. Close travel.buyer, or expect room in about 18 min if idle VMs stay idle.";
    let lab = answering(400, refused("quota", message)).await?;
    let told = "This machine's VMs may use 2304 MiB and 2304 are in use; this one needs 1152. Yours: travel/buyer, idle 12 min; travel, idle 3 min. Close travel/buyer, or expect room in about 18 min if idle VMs stay idle.";
    assert_ran(
        &lab.run("ssh qa -- true").await?,
        75,
        "",
        &format!("ssh: {told}"),
    );
    let lab = lab.chat("text/csv", b"a");
    assert_ran(
        &lab.run("scp chat-asset:1 qa:a.csv").await?,
        75,
        "",
        &format!("scp: {told}"),
    );
    assert_eq!(lab.lines()?.len(), 2, "nothing is tried again");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn what_did_not_run_says_why_in_the_runners_words() -> TestResult {
    let (lab, slot) = changing().await?;
    let mut sent = 0;
    for (status, answer, stderr) in [
        (
            200,
            refused(
                "still_starting",
                "qa.buyer is still starting; send the command again.",
            ),
            "ssh: not run: qa/buyer is still starting; send the command again.",
        ),
        (
            400,
            refused(
                "bad_profile",
                "no profile here is named \"qa\"; there are shop and travel",
            ),
            "ssh: not run: no profile here is named \"qa\"; there are shop and travel",
        ),
        (
            200,
            unmet(json!([{"name":"persona","kind":"jwt","stage":"sign_in","code":"refused","retryable":false,"status":401,"message":"the login was already used"}])),
            "ssh: not run: precondition failed\n  persona: refused (status 401); don't run the same command again: the login was already used",
        ),
        (
            200,
            unmet(json!([
                {"name":"persona","kind":"jwt","stage":"sign_in","code":"refused","retryable":true,"status":503,"message":"Back in\r\n  a minute\n"},
                {"name":"shop","kind":"jwt","stage":"sign_in","code":"unreachable","retryable":true,"message":"the site could not be reached: deadline has elapsed; send the command again with a new login"},
                {"name":"admin","kind":"jwt","stage":"sign_in","code":"no_session","retryable":false,"status":200,"message":"the site answered 200 OK and set no _site_session cookie: hello stranger"},
                {"name":"mute","kind":"jwt","stage":"sign_in","code":"refused","retryable":false,"status":403,"message":""},
                {"name":"site","kind":"jwt","stage":"verify","code":"missing","retryable":false}
            ])),
            "ssh: not run: precondition failed
  persona: refused (status 503); run the same command again, it brings a new login: Back in a minute
  shop: unreachable; run the same command again, it brings a new login: the site could not be reached: deadline has elapsed; send the command again with a new login
  admin: no session (status 200); don't run the same command again: the site answered 200 OK and set no _site_session cookie: hello stranger
  mute: refused (status 403); don't run the same command again
  site: missing; add --precondition site=LOGIN@SITE, with a login that ssh --help lists; if it lists none for this, ask the operator",
        ),
        (
            200,
            unmet(json!([
                {"name":"site","kind":"jwt","stage":"verify","code":"missing","retryable":false},
                {"name":"admin","kind":"jwt","stage":"verify","code":"missing","retryable":false}
            ])),
            "ssh: not run: precondition failed
  site: missing; add --precondition site=LOGIN@SITE, with a login that ssh --help lists; if it lists none for this, ask the operator
  admin: missing; add --precondition admin=LOGIN@SITE, with a login that ssh --help lists; if it lists none for this, ask the operator",
        ),
        (
            502,
            json!({"outcome":"unknown","message":"qa.buyer was closed while the command ran."}),
            "ssh: the command may have run: qa/buyer was closed while the command ran.",
        ),
        (
            401,
            json!({"error":"unauthorized","reason":"expired"}),
            "ssh: the runner refused the login (expired); the operator has to fix it",
        ),
        (
            502,
            json!("bad gateway"),
            "ssh: the command may have run: the runner answered 502: \"bad gateway\"",
        ),
        (
            413,
            json!("too large"),
            "ssh: the runner answered 413: \"too large\"",
        ),
    ] {
        *slot.lock().unwrap() = (status, answer);
        assert_ran(&lab.run("ssh qa/buyer -- true").await?, 255, "", stderr);
        sent += 1;
        assert_eq!(lab.lines()?.len(), sent, "nothing is tried again");
    }
    Ok(())
}

/// The broker passes on 1 KiB, and a site can answer a login with a whole page.
#[tokio::test(flavor = "multi_thread")]
async fn a_sites_long_words_push_out_no_slot_and_no_advice() -> TestResult {
    let page = "<p>é sorry</p>\n".repeat(280);
    let failed = |name: &str, status: u16, message: &str| json!({"name":name,"kind":"jwt","stage":"sign_in","code":"refused","retryable":status >= 500,"status":status,"message":message});
    let lab = answering(
        200,
        unmet(json!([
            failed("persona", 401, "already used"),
            failed("shop", 502, &page),
            failed("admin", 403, &page),
        ])),
    )
    .await?;
    let ran = lab.run("ssh qa -- true").await?;
    assert_eq!((ran.status, ran.stdout.as_str()), (255, ""));
    let text = ran.stderr.strip_suffix('\n').unwrap();
    assert!(
        (1_000..=1_024).contains(&ran.stderr.len()),
        "{}",
        ran.stderr.len()
    );
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(
        lines[1],
        "  persona: refused (status 401); don't run the same command again: already used"
    );
    for (line, start) in [
        (
            lines[2],
            "  shop: refused (status 502); run the same command again, it brings a new login: <p>é sorry</p> <p>é",
        ),
        (
            lines[3],
            "  admin: refused (status 403); don't run the same command again: <p>é sorry</p> <p>é",
        ),
    ] {
        assert!(line.starts_with(start) && line.ends_with('…'), "{line}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_runner_fixture_json_reaches_the_caller_as_a_parse_error() -> TestResult {
    let lab = Lab::new(|_| {
        let budget: Value = serde_json::from_str("{")?;
        Ok(Answer::json(200, json!({"sessions": [], "budget": budget})))
    })
    .await?;
    let Err(error) = lab.run("ssh --list").await else {
        return Err("a broken fixture must not look like a lost reply".into());
    };
    let cause = error.downcast::<serde_json::Error>()?;
    assert!(cause.is_eof());
    assert_eq!((cause.line(), cause.column()), (1, 1));
    Ok(())
}

/// A runner that is restarted drops its connections, and the command may have done its work by then.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_says_what_may_have_happened_and_only_then() -> TestResult {
    for answer in [Answer::lost as fn() -> Answer, || {
        Answer::json(200, executed(0, "half", "")).claiming(400)
    }] {
        let lab = Lab::new(move |_| Ok(answer()))
            .await?
            .chat("text/csv", b"a");
        for (line, stderr) in [
            (
                "ssh qa -- browse click button Pay",
                "ssh: the command may have run: the runner's answer did not arrive (protocol: HTTP transport failed); look before you repeat it",
            ),
            (
                "scp chat-asset:1 qa:a.csv",
                "scp: the file may have been copied: the runner's answer did not arrive (protocol: HTTP transport failed); look before you repeat it",
            ),
            (
                "scp qa:a.csv",
                "scp: the runner's answer did not arrive: protocol: HTTP transport failed",
            ),
            (
                "ssh --list",
                "ssh: the runner's answer did not arrive: protocol: HTTP transport failed",
            ),
        ] {
            assert_ran(&lab.run(line).await?, 255, "", stderr);
        }
        assert_eq!(lab.lines()?.len(), 4, "nothing is tried again");
    }

    // Nothing listens there any more, so nothing can have run.
    let gone = TcpListener::bind("127.0.0.1:0").unwrap();
    let authority = gone.local_addr().unwrap().to_string();
    drop(gone);
    let lab = Lab::against(&authority, json!({}), ExampleMap::SecureFile)
        .await?
        .chat("text/csv", b"a");
    for (line, word) in [
        ("ssh qa -- true", "ssh"),
        ("scp chat-asset:1 qa:a.csv", "scp"),
        ("ssh --list", "ssh"),
    ] {
        let told =
            format!("{word}: the request did not reach the runner: connect: HTTP transport failed");
        assert_ran(&lab.run(line).await?, 255, "", &told);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_into_a_directory_stays_in_that_directory() -> TestResult {
    let lab = Lab::new(|seen| {
        Ok(match seen.method.as_str() {
            "GET" => Answer::file(b"clip"),
            _ => Answer::empty(),
        })
    })
    .await?;
    lab.run("scp qa:clip.mp4 .").await?;
    let cases = [
        ("", "clip.mp4"),
        (".", "clip.mp4"),
        ("./", "./clip.mp4"),
        ("./artifacts/", "./artifacts/clip.mp4"),
        ("../", "../clip.mp4"),
        (".config/", ".config/clip.mp4"),
        ("/artifacts/", "/artifacts/clip.mp4"),
        ("/", "/clip.mp4"),
    ];
    for (directory, _) in cases {
        let ran = lab.run(&format!("scp clip.mp4 qa:{directory}")).await?;
        assert_eq!(ran.status, 0, "{directory}: {}", ran.stderr);
    }
    assert_eq!(
        lab.lines()?[1..],
        cases.map(|(_, path)| format!("PUT /runner/v1/sessions/qa.default/files?path={path}"))
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stdin_goes_to_the_command_and_too_much_of_it_starts_no_vm() -> TestResult {
    let lab = answering(200, executed(0, "", "")).await?;
    let ran = lab
        .run_with("ssh qa -- cat", Some("prix: 3 €\n".as_bytes()), None)
        .await?;
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    assert_eq!(lab.seen.lock().unwrap()[0].json()?["stdin"], "prix: 3 €\n");
    // The command is 2 + 2 + 3 bytes of the 24,576.
    let most = vec![b'a'; 24_576 - 7];
    let ran = lab.run_with("ssh qa -- cat", Some(&most), None).await?;
    assert_eq!(ran.status, 0, "{}", ran.stderr);
    let ran = lab
        .run_with("ssh qa -- cat", Some(&vec![b'a'; most.len() + 1]), None)
        .await?;
    assert_ran(
        &ran,
        255,
        "",
        "ssh: not run: stdin and the command may have 24576 bytes together; copy the file in with scp",
    );
    let ran = lab
        .run_with("ssh qa -- cat", Some(b"PK\x03\x04\xff"), None)
        .await?;
    assert_eq!(ran.status, 255);
    assert!(
        ran.stderr
            .starts_with("ssh: not run: stdin must be UTF-8 text; copy the file in with scp")
    );
    assert_eq!(lab.lines()?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listing_shows_every_state_and_a_stopped_vms_disk() -> TestResult {
    let lab = answering(
        200,
        json!({
            "sessions": [
                {"sessionId":"s-1","name":"default","profile":"travel","state":"pending","memoryMiB":1152,"ageSeconds":4,"idleSeconds":4,"endsInSeconds":1796},
                {"sessionId":"s-2","name":"buyer","profile":"travel","state":"down","reason":"boot_failure","memoryMiB":512,"ageSeconds":4000,"idleSeconds":3700,"endsInSeconds":0}
            ],
            "stopped": [{"name":"old","profile":"qa","diskMiB":4096,"diskUsedMiB":310,"idleSeconds":7200}],
            "budget": budget()?
        }),
    )
    .await?;
    assert_ran(
        &lab.run("ssh --list").await?,
        0,
        "\
VM            STATE                MEMORY    DISK             IDLE       ENDS IF UNUSED
travel        pending              1152 MiB  -                4 s        in 29 min
travel/buyer  down (boot failure)  512 MiB   -                1 h 1 min  in 0 s
qa/old        stopped              -         310 of 4096 MiB  2 h        -

You run 1 of 2 VMs.
This machine's VMs, everyone's together, use 1152 of 2304 MiB; 1152 MiB is free.
",
        "",
    );
    Ok(())
}

/// The answers are the runner's own: its README, and its test of three profiles.
#[tokio::test(flavor = "multi_thread")]
async fn the_listing_ends_with_the_vms_there_are_what_each_opens_and_its_logins() -> TestResult {
    const TODAY: &str = "\
You have no VMs.

You run 1 of 2 VMs.
This machine's VMs, everyone's together, use 1152 of 2304 MiB; 1152 MiB is free.
";
    let (lab, slot) = changing().await?;
    // No VM there is, and a runner from before `profiles`.
    for answer in [
        json!({"sessions": [], "budget": budget()?, "profiles": []}),
        json!({"sessions": [], "budget": budget()?}),
    ] {
        *slot.lock().unwrap() = (200, answer);
        assert_ran(&lab.run("ssh --list").await?, 0, TODAY, "");
    }
    *slot.lock().unwrap() = (
        200,
        json!({"sessions": [], "budget": budget()?, "profiles": [
            {"name":"qa","opens":["https://*.site.example"],"takes":["persona"],"memoryMiB":1152},
            {"name":"travel","opens":["https://z.example:8443","http://a.example"],"takes":[],"memoryMiB":1152},
            {"name":"build","opens":["https://b.example"],"takes":["admin","site"],"memoryMiB":640}
        ]}),
    );
    let there_are = "
VMs you can ask for:
  qa      1152 MiB  opens https://*.site.example
                    needs a login: --precondition persona=LOGIN@SITE (your logins: ssh --help)
  travel  1152 MiB  opens https://z.example:8443, http://a.example
  build    640 MiB  opens https://b.example
                    needs logins: --precondition admin=LOGIN@SITE --precondition site=LOGIN@SITE (your logins: ssh --help)
If a rule refuses a start, that is final: this person or this chat isn't allowed that VM. Say so, and don't try another name.
";
    assert_ran(
        &lab.run("ssh --list").await?,
        0,
        &format!("{TODAY}{there_are}"),
        "",
    );
    Ok(())
}

/// The runner lists every profile to everybody, so the broker's policy has the last word.
#[tokio::test(flavor = "multi_thread")]
async fn a_listed_vm_that_policy_forbids_is_refused_by_the_broker_and_not_as_a_wrong_name()
-> TestResult {
    let lab = Lab::new(|seen| {
        Ok(match seen.method.as_str() {
            "GET" => Answer::json(
                200,
                json!({"sessions": [], "budget": budget()?, "profiles": [
                    {"name":FENCED,"opens":["https://a.example"],"takes":[],"memoryMiB":1152}
                ]}),
            ),
            _ => Answer::json(200, executed(0, "", "")),
        })
    })
    .await?
    .chat("text/csv", b"a");
    let ran = lab.run("ssh --list").await?;
    assert!(
        ran.stdout
            .contains("\n  fenced  1152 MiB  opens https://a.example\n")
    );
    for (line, told) in [
        (
            format!("ssh {FENCED} -- true"),
            [
                "a rule here refuses POST /runner/v1/sessions/fenced.default/exec",
                "ssh: the broker did not send the request: HTTP request denied by policy",
            ],
        ),
        (
            format!(
                "ssh --precondition persona={BUYER}@https://pr-12.site.example {FENCED}/a -- true"
            ),
            [
                "a rule here refuses POST /runner/v1/sessions/fenced.a/exec",
                "ssh: the broker did not send the request: HTTP request denied by policy",
            ],
        ),
        (
            format!("scp chat-asset:1 {FENCED}:a.csv"),
            [
                "a rule here refuses PUT /runner/v1/sessions/fenced.default/files",
                "scp: the broker did not send the request: HTTP request denied by policy",
            ],
        ),
    ] {
        let ran = lab.run(&line).await?;
        assert_ne!(ran.status, 0, "{line}");
        for told in told {
            assert!(ran.stderr.contains(told), "{line}: {}", ran.stderr);
        }
        assert!(!ran.stderr.contains("no profile"), "{}", ran.stderr);
    }
    assert_eq!(lab.lines()?, ["GET /runner/v1/sessions"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_or_close_that_failed_says_what_is_left() -> TestResult {
    let kept = "Disks are not kept here, so a stop would delete travel.buyer's files. Close travel.buyer to delete them, or leave it running.";
    let (lab, slot) = changing().await?;
    *slot.lock().unwrap() = (409, json!({"error":"disk_not_kept","message":kept}));
    assert_ran(
        &lab.run("ssh --stop travel/buyer").await?,
        255,
        "",
        "ssh: Disks are not kept here, so a stop would delete travel/buyer's files. Close travel/buyer to delete them, or leave it running.",
    );
    for (status, error, stderr) in [
        (
            404,
            "unknown_session",
            "ssh: you have no VM named travel/buyer; `ssh --list` shows yours",
        ),
        (
            504,
            "session_delete_timeout",
            "ssh: travel/buyer is not gone yet; the runner keeps trying, and `ssh --list` shows it until then",
        ),
        (
            503,
            "unavailable",
            "ssh: the runner answered 503: {\"error\":\"unavailable\"}",
        ),
    ] {
        *slot.lock().unwrap() = (status, json!({"error": error}));
        assert_ran(&lab.run("ssh --close travel/buyer").await?, 255, "", stderr);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_with_a_space_or_a_sign_reaches_the_runner_whole() -> TestResult {
    let lab = serving(b"menu").await?;
    let ran = lab
        .run("scp 'qa/buyer:/artifacts/café menu+50%&#1.txt' 'out menu.txt'")
        .await?;
    assert_ran(
        &ran,
        0,
        "copied qa/buyer:/artifacts/café menu+50%&#1.txt to out menu.txt, 4 bytes\n",
        "",
    );
    let ran = lab.run("scp 'qa/buyer:my list.txt'").await?;
    assert_eq!(ran.attached, [("text/plain".into(), b"menu".to_vec())]);
    assert_eq!(
        lab.lines()?,
        [
            "GET /runner/v1/sessions/qa.buyer/files?path=/artifacts/caf%C3%A9%20menu%2B50%25%26%231.txt",
            "GET /runner/v1/sessions/qa.buyer/files?path=my%20list.txt",
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn every_file_attaches_as_what_it_is_with_its_bytes_unchanged() -> TestResult {
    // Bytes that are neither text nor base64, with a zero and line ends of both kinds.
    const BYTES: &[u8] = b"PK\x03\x04\x00\xff\xfe\r\n\n%PDF-1.7\n\x80";
    let lab = serving(BYTES).await?;
    for (name, content_type) in [
        (
            "sales.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        (
            "letter.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        ("bill.pdf", "application/pdf"),
        ("clip.mp4", "video/mp4"),
        ("clip.mp3", "audio/mpeg"),
        ("clip.wav", "audio/wav"),
        ("clip.ogg", "audio/ogg"),
        ("clip.opus", "audio/ogg"),
        ("clip.m4a", "audio/mp4"),
        ("clip.aac", "audio/aac"),
        ("clip.flac", "audio/flac"),
        ("page.PNG", "image/png"),
        ("page.jpg", "image/jpeg"),
        ("page.jpeg", "image/jpeg"),
        ("page.gif", "image/gif"),
        ("log.txt", "text/plain"),
        ("cart.csv", "text/csv"),
        ("notes.md", "text/markdown"),
        ("data.json", "application/json"),
        ("page.html", "text/html"),
        ("all.zip", "application/octet-stream"),
        ("Makefile", "application/octet-stream"),
    ] {
        let ran = lab.run(&format!("scp qa:/artifacts/{name}")).await?;
        assert_eq!(ran.status, 0, "{name}: {}", ran.stderr);
        assert_eq!(
            ran.attached,
            [(content_type.into(), BYTES.to_vec())],
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_went_wrong_leaves_nothing_behind() -> TestResult {
    for (answer, stderr) in [
        (
            (|| Answer::file(b"whole").with_body(b"other")) as fn() -> Answer,
            "scp: the file arrived damaged and was thrown away; run the same scp again",
        ),
        (
            || {
                Answer::json(
                    200,
                    json!({"entries":[{"name":"a","type":"file","bytes":1}]}),
                )
            },
            "scp: /artifacts/a.png is a directory; scp copies one file. `ssh qa -- ls '/artifacts/a.png'` lists it",
        ),
        (
            || {
                Answer::json(
                    404,
                    refused("not_found", "There is no qa.default.png in qa.default."),
                )
            },
            "scp: not copied: There is no qa.default.png in qa.",
        ),
    ] {
        let lab = Lab::new(move |_| Ok(answer())).await?;
        let ran = lab.run("scp qa:/artifacts/a.png").await?;
        assert_ran(&ran, 255, "", stderr);
        assert!(ran.attached.is_empty());
        let ran = lab.run("scp qa:/artifacts/a.png out.png").await?;
        assert_ran(&ran, 255, "", stderr);
        let ran = lab.run("scp out.png qa:a.png").await?;
        assert_ran(
            &ran,
            255,
            "",
            "scp: out.png in the workspace: there is no such file or directory",
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_that_breaks_off_attaches_nothing() -> TestResult {
    let lab = Lab::new(|_| Ok(Answer::file(b"half").claiming(400))).await?;
    let ran = lab.run("scp qa:/artifacts/a.png").await?;
    assert_ne!(ran.status, 0);
    assert!(ran.attached.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_replaces_a_workspace_file_and_needs_its_directory() -> TestResult {
    let lab = Lab::new(|seen| {
        Ok(match seen.method.as_str() {
            "GET" => Answer::file(seen.target.as_bytes()),
            _ => Answer::empty(),
        })
    })
    .await?;
    for from in ["first", "second"] {
        let ran = lab.run(&format!("scp qa:{from} kept.txt")).await?;
        assert_eq!(ran.status, 0, "{}", ran.stderr);
    }
    lab.run("scp kept.txt qa:").await?;
    let ran = lab.run("scp qa:third no/such/kept.txt").await?;
    assert_ran(
        &ran,
        255,
        "",
        "scp: no/such/kept.txt in the workspace: there is no such file or directory",
    );
    let seen = lab.seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "a place that takes no file is refused first");
    assert_eq!(
        seen[2].line(),
        "PUT /runner/v1/sessions/qa.default/files?path=kept.txt"
    );
    assert_eq!(seen[2].body, seen[1].target.as_bytes());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_largest_file_fits_both_ways_and_one_byte_more_does_not() -> TestResult {
    let lab = Lab::new(|seen| {
        Ok(match seen.method.as_str() {
            "GET" => Answer::file(&vec![7; 8 * 1024 * 1024]),
            _ => Answer::empty(),
        })
    })
    .await?
    .chat("application/zip", &vec![7; 8 * 1024 * 1024])
    .chat("application/zip", &vec![7; 8 * 1024 * 1024 + 1]);
    for line in [
        "scp qa:big.zip .",
        "scp qa:big.zip",
        "scp big.zip qa:again.zip",
        "scp chat-asset:1 qa:big.zip",
    ] {
        let ran = lab.run(line).await?;
        assert_eq!(ran.status, 0, "{line}: {}", ran.stderr);
    }
    assert_eq!(lab.seen.lock().unwrap()[2].body.len(), 8 * 1024 * 1024);
    let ran = lab.run("scp chat-asset:2 qa:big.zip").await?;
    assert_ran(
        &ran,
        255,
        "",
        "scp: the file has 8388609 bytes and scp carries 8388608 (8 MiB); split or shrink it",
    );
    assert_eq!(lab.lines()?.len(), 4);

    // The runner serves files of up to 64 MiB.
    let lab = Lab::new(|_| Ok(Answer::file(&vec![7; 64 * 1024 * 1024]))).await?;
    for line in ["scp qa:huge.zip", "scp qa:huge.zip ."] {
        let ran = lab.run(line).await?;
        assert_ran(
            &ran,
            255,
            "",
            "scp: the file has 67108864 bytes and scp carries 8388608 (8 MiB); split or shrink it",
        );
        assert!(ran.attached.is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_in_that_was_refused_or_lost_says_so() -> TestResult {
    let (lab, slot) = changing().await?;
    let lab = lab.chat("text/csv", b"a,b\n");
    let mut sent = 0;
    for (status, answer, stderr) in [
        (
            409,
            refused(
                "needs_command",
                "qa.default needs a login to start; run a command in it first.",
            ),
            "scp: not copied: qa needs a login to start; run a command in it first.",
        ),
        (
            200,
            unmet(
                json!([{"name":"site","kind":"jwt","stage":"verify","code":"missing","retryable":false}]),
            ),
            "scp: not copied: precondition failed\n  site: missing; add --precondition site=LOGIN@SITE, with a login that ssh --help lists; if it lists none for this, ask the operator",
        ),
        (
            502,
            json!({"outcome":"unknown","message":"The connection broke; look before sending it again."}),
            "scp: the file may have been copied: The connection broke; look before sending it again.",
        ),
    ] {
        *slot.lock().unwrap() = (status, answer);
        assert_ran(
            &lab.run("scp chat-asset:1 qa:a.csv").await?,
            255,
            "",
            stderr,
        );
        sent += 1;
        assert_eq!(lab.lines()?.len(), sent, "nothing is tried again");
    }
    let ran = lab.run("scp chat-asset:9 qa:a.csv").await?;
    assert_ne!(ran.status, 0);
    assert!(ran.stderr.contains("chat-asset:9"), "{}", ran.stderr);
    assert_eq!(lab.lines()?.len(), sent);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_workspace_the_attach_form_is_named_and_no_request_is_made() -> TestResult {
    let lab = Lab::with_settings(json!({"workspace": false}), |seen| {
        Ok(match seen.method.as_str() {
            "GET" => Answer::file(b"png"),
            _ => Answer::empty(),
        })
    })
    .await?
    .chat("text/csv", b"a");
    let told = "scp: there is no workspace here. `scp VM:PATH`, without the `.`, attaches the file for the chat; `scp chat-asset:N VM:PATH` copies a chat file in";
    assert_ran(&lab.run("scp qa:/artifacts/a.png .").await?, 255, "", told);
    assert_ran(&lab.run("scp a.png qa:a.png").await?, 255, "", told);
    assert!(lab.lines()?.is_empty());
    assert_eq!(lab.run("scp qa:/artifacts/a.png").await?.attached.len(), 1);
    assert_eq!(lab.run("scp chat-asset:1 qa:a.csv").await?.status, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_is_wrong_is_the_operators_to_fix() -> TestResult {
    for settings in [
        json!({"unknown": true}),
        json!({"workspace": "no"}),
        json!({"baseUrl": "https://user@runner.example"}),
    ] {
        let lab = Lab::with_settings(settings.clone(), |_| Ok(Answer::empty())).await?;
        let ran = lab.run("ssh --list").await?;
        assert_ne!(ran.status, 0, "{settings}");
        assert!(lab.lines()?.is_empty());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_the_caller_may_not_use_reaches_no_runner() -> TestResult {
    let lab = answering(200, executed(0, "", "")).await?;
    let ran = lab
        .run("ssh --secret drn:secret:vm/other qa -- true")
        .await?;
    assert_ne!(ran.status, 0);
    assert!(lab.lines()?.is_empty());
    Ok(())
}

#[test]
fn example_bootstrap_can_request_only_the_two_named_accounts() -> TestResult {
    use serde::Deserialize as _;
    let documents =
        serde_yaml_ng::Deserializer::from_str(include_str!("../examples/bootstrap-rbac.yaml"))
            .map(Value::deserialize)
            .collect::<Result<Vec<_>, _>>()?;
    let [role, binding] = documents.as_slice() else {
        return Err("expected a Role and RoleBinding".into());
    };
    assert_eq!(role["kind"], "Role");
    assert_eq!(role["metadata"]["namespace"], "vm-clients");
    assert_eq!(binding["kind"], "RoleBinding");
    assert_eq!(binding["metadata"]["namespace"], "vm-clients");
    assert_eq!(
        binding["roleRef"],
        json!({"apiGroup":"rbac.authorization.k8s.io","kind":"Role","name":role["metadata"]["name"]})
    );
    assert_eq!(
        binding["subjects"],
        json!([{"kind":"ServiceAccount","namespace":"broker","name":"vm-bootstrap"}])
    );
    let rules = role["rules"].as_array().ok_or("missing rules")?;
    assert_eq!(rules.len(), 1);
    let rule = &rules[0];
    assert_eq!(rule["apiGroups"], json!([""]));
    assert_eq!(rule["resources"], json!(["serviceaccounts/token"]));
    assert_eq!(rule["verbs"], json!(["create"]));
    let names = rule["resourceNames"]
        .as_array()
        .ok_or("unrestricted token creation")?;
    assert_eq!(names.len(), 2);
    for (name, allowed) in [("vm-blue", true), ("vm-green", true), ("unrelated", false)] {
        assert_eq!(names.contains(&json!(name)), allowed, "{name}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn example_runner_and_site_access_by_principal() -> TestResult {
    const SITE: &str = "https://pr-12.site.example";
    for map in [ExampleMap::SecureFile, ExampleMap::TokenRequest] {
        let mut lab = Lab::with_map(json!({}), map, |seen| {
            if seen.method != "POST" {
                assert!(!seen.head.contains("x-dekopon-vm-precondition:"));
            }
            Ok(match seen.line().as_str() {
                "GET /runner/v1/sessions" => {
                    Answer::json(200, json!({"sessions": [], "budget": budget()?}))
                }
                "PUT /runner/v1/sessions/qa.default/files?path=cart.csv" => Answer::empty(),
                "GET /runner/v1/sessions/qa.default/files?path=cart.csv" => Answer::file(b"cart"),
                "POST /runner/v1/sessions/qa.default/exec" => {
                    let sent = sent_logins(seen)?;
                    assert_eq!(sent.len(), 1);
                    assert_eq!(sent[0]["name"], "persona");
                    assert!(sent[0]["value"] == login_token(BUYER, Some(SITE)));
                    Answer::json(200, executed(0, "opened\n", ""))
                }
                line => return Err(format!("unexpected runner call {line}").into()),
            })
        })
        .await?
        .chat("text/csv", b"cart");
        for (caller, other) in [("blue", "green"), ("green", "blue")] {
            lab.caller = caller;
            let before = lab.lines()?.len();
            for line in [
                "ssh --list",
                "scp chat-asset:1 qa:cart.csv",
                "scp qa:cart.csv",
            ] {
                let ran = lab.run(line).await?;
                assert_eq!(ran.status, 0, "{map:?} {caller} {line}: {}", ran.stderr);
            }
            assert_eq!(lab.lines()?.len(), before + 3);
            let refused = lab
                .run(&format!("ssh --list --secret drn:secret:vm/{other}"))
                .await?;
            assert_ne!(refused.status, 0);
            assert!(
                refused.stderr.contains("can't be used here"),
                "{}",
                refused.stderr
            );
            let login = |site: &str| {
                format!("ssh --precondition persona={BUYER}@{site} qa -- browse open {site}")
            };
            if caller == "blue" {
                let wrong_site = lab.run(&login("https://pr-13.site.example")).await?;
                assert_ne!(wrong_site.status, 0);
                assert!(
                    wrong_site
                        .stderr
                        .contains(&format!("persona: {BUYER} is good only for {SITE}.")),
                    "{}",
                    wrong_site.stderr
                );
                assert_eq!(lab.lines()?.len(), before + 3);
                assert_ran(&lab.run(&login(SITE)).await?, 0, "opened\n", "");
                assert_eq!(lab.lines()?.len(), before + 4);
            } else {
                let refused = lab.run(&login(SITE)).await?;
                assert_ne!(refused.status, 0);
                assert!(
                    refused
                        .stderr
                        .contains("persona: this login can't be used here"),
                    "{}",
                    refused.stderr
                );
                assert_eq!(lab.lines()?.len(), before + 3);
            }
        }
    }
    Ok(())
}

fn sent_logins(seen: &support::Seen) -> TestResult<Vec<Value>> {
    let header = seen
        .head
        .lines()
        .find_map(|line| line.strip_prefix("x-dekopon-vm-precondition: v1."))
        .ok_or("missing site login")?;
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header)?)?)
}

fn starting_with(logins: &[(&str, &str, Option<&str>)]) -> String {
    let logins: String = logins
        .iter()
        .map(|(slot, login, site)| {
            let site = site.map(|site| format!("@{site}")).unwrap_or_default();
            format!("--precondition {slot}={login}{site} ")
        })
        .collect();
    format!("ssh {logins}qa -- browse open https://site.example")
}

#[tokio::test(flavor = "multi_thread")]
async fn each_login_reaches_the_exec_request_for_its_site_beside_the_runners_bearer() -> TestResult
{
    let lab = answering(200, executed(0, "", "")).await?;
    let cases = [
        &[("persona", BUYER, None)][..],
        &[("persona", BUYER, Some("https://pr-12.site.example"))],
        &[
            ("persona", BUYER, Some("https://pr-12.site.example")),
            ("second_persona", SELLER, Some("https://pr-13.site.example")),
        ],
        // With the runner's login named as well.
        &[("persona", BUYER, Some("https://pr-12.site.example"))],
    ];
    for (index, logins) in cases.iter().enumerate() {
        let mut line = starting_with(logins);
        if index == cases.len() - 1 {
            line = line.replacen("ssh", "ssh --secret drn:secret:vm/blue", 1);
        }
        assert_ran(&lab.run(&line).await?, 0, "", "");
    }
    // The stub has already refused any request without the runner's bearer.
    let seen = lab.seen.lock().unwrap();
    assert_eq!(seen.len(), cases.len());
    for (seen, logins) in seen.iter().zip(cases) {
        assert_eq!(seen.line(), "POST /runner/v1/sessions/qa.default/exec");
        let sent = sent_logins(seen)?;
        assert_eq!(sent.len(), logins.len());
        for (actual, (slot, login, site)) in sent.iter().zip(logins) {
            assert_eq!(actual["name"], *slot);
            assert!(actual["value"] == login_token(login, *site));
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_that_is_not_granted_or_expired_is_refused_by_its_slot() -> TestResult {
    let lab = answering(200, executed(0, "", "")).await?;
    let ran = lab
        .run(&starting_with(&[
            ("persona", BUYER, None),
            ("admin", UNGRANTED, None),
        ]))
        .await?;
    assert_ne!(ran.status, 0);
    assert!(
        ran.stderr
            .contains("admin: this login can't be used here (retryable=false)"),
        "{}",
        ran.stderr
    );
    // stdin is read before the request goes, and this one is slower than the login lasts.
    let ran = lab
        .run_slowly(
            &starting_with(&[("persona", BRIEF, None)]),
            Duration::from_secs(3),
        )
        .await?;
    assert_ne!(ran.status, 0);
    assert!(
        ran.stderr
            .contains("persona: login expired before exec (retryable=true)"),
        "{}",
        ran.stderr
    );
    // The broker knows the login's family; `ssh` only knows what a site looks like.
    let ran = lab
        .run(&starting_with(&[(
            "persona",
            SELLER,
            Some("https://other.example"),
        )]))
        .await?;
    assert_ne!(ran.status, 0);
    assert!(
        ran.stderr.contains(
            "persona: drn:secret:site/seller is good only for a site of https://*.site.example."
        ),
        "{}",
        ran.stderr
    );
    assert!(lab.lines()?.is_empty());
    Ok(())
}

/// The gateway drops a call when a person presses Stop or a script is ended.
#[tokio::test(flavor = "multi_thread")]
async fn hanging_up_closes_the_connection_and_sends_nothing_more() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let authority = listener.local_addr().unwrap().to_string();
    let lab = Lab::against(&authority, json!({}), ExampleMap::SecureFile).await?;
    let (arrived, waiting) = tokio::sync::oneshot::channel();
    let runner = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 4_096];
        while !request.ends_with(b"\"deadlineMs\":240000}") {
            let read = stream.read(&mut chunk).unwrap();
            assert_ne!(read, 0, "the request was cut off");
            request.extend_from_slice(&chunk[..read]);
        }
        arrived.send(()).unwrap();
        // `sleep 200` runs: nothing is answered, and the next thing here is the hang-up.
        assert_eq!(stream.read(&mut chunk).unwrap(), 0);
        let closed = Instant::now();
        listener.set_nonblocking(true).unwrap();
        while closed.elapsed() < Duration::from_secs(1) {
            assert!(listener.accept().is_err(), "another request followed");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let (hang_up, cancelled) = tokio::sync::watch::channel(false);
    let started = Instant::now();
    let (ran, ()) = tokio::try_join!(
        lab.run_with("ssh qa -- sleep 200", None, Some(cancelled)),
        async {
            waiting.await?;
            hang_up.send(true)?;
            Ok(())
        }
    )?;
    assert_ne!(ran.status, 0);
    assert!(started.elapsed() < Duration::from_secs(30));
    tokio::task::spawn_blocking(move || runner.join().unwrap())
        .await
        .unwrap();
    Ok(())
}
