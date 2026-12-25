use super::*;
use dekopon_provider_sdk::{CommandRunOutcome, SecretUseProposal, VmPrecondition};
use serde_json::Value;

const SECRET: &str = "drn:secret:vm/token";

/// `scp` arrives as `ssh` with the alias's word in front.
fn run(line: &str, piped: bool) -> CommandRunOutcome {
    let words = shlex::split(line).unwrap();
    let argv: Vec<_> = match words[0].as_str() {
        "ssh" => words[1..].to_vec(),
        "scp" => [Vm::ALIASES[0].args[0].to_owned()]
            .into_iter()
            .chain(words[1..].iter().cloned())
            .collect(),
        other => panic!("no word {other}"),
    };
    provider::command::<Vm>(&argv, piped)
}

fn proposed(line: &str) -> (String, Value) {
    match run(line, false) {
        CommandRunOutcome::Proposed {
            capability,
            input,
            secret_use: None,
        } => (capability.to_string(), input),
        other => panic!("{line}: {other:?}"),
    }
}

fn refused(line: &str) -> String {
    match run(line, false) {
        CommandRunOutcome::Failed { error } if error.code == "usage" => error.message,
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn the_manifest_has_six_capabilities_with_closed_inputs() {
    let manifest = provider::manifest::<Vm>().unwrap();
    assert_eq!(manifest.id.as_str(), "vm");
    assert_eq!(manifest.command_words, ["ssh"]);
    assert_eq!(
        manifest
            .capabilities
            .iter()
            .map(|capability| (capability.id.as_str(), capability.effect, capability.risk))
            .collect::<Vec<_>>(),
        [
            ("vm.exec", EffectKind::ExternalWrite, RiskLevel::High),
            ("vm.copy-in", EffectKind::LocalWrite, RiskLevel::Low),
            ("vm.copy-out", EffectKind::LocalWrite, RiskLevel::Low),
            ("vm.session.list", EffectKind::ReadOnly, RiskLevel::Low),
            ("vm.session.stop", EffectKind::ExternalWrite, RiskLevel::Low),
            (
                "vm.session.close",
                EffectKind::ExternalWrite,
                RiskLevel::Low
            ),
        ]
    );
    for capability in &manifest.capabilities {
        assert_eq!(capability.input_schema["additionalProperties"], false);
    }
}

#[test]
fn one_name_means_the_same_vm_in_every_form() {
    for (vm, profile, name) in [
        ("qa", "qa", "default"),
        ("qa/buyer", "qa", "buyer"),
        ("a-1/2b", "a-1", "2b"),
    ] {
        for line in [
            format!("ssh {vm} -- true"),
            format!("ssh --stop {vm}"),
            format!("ssh --close {vm}"),
            format!("scp {vm}:a ."),
            format!("scp {vm}:a"),
            format!("scp a {vm}:"),
        ] {
            let (_, input) = proposed(&line);
            assert_eq!(
                (&input["profile"], &input["name"]),
                (&profile.into(), &name.into()),
                "{line}"
            );
        }
    }
    let long = "a".repeat(64);
    for name in [
        "QA", "-qa/x", "qa/", "/x", "qa/a/b", "qa.buyer", "q a", &long,
    ] {
        for line in [
            format!("ssh '{name}' -- true"),
            format!("ssh --stop '{name}'"),
        ] {
            let told = refused(&line);
            assert!(told.starts_with("ssh: "), "{line}: {told}");
        }
    }
}

#[test]
fn a_command_gets_all_the_time_there_is_unless_it_asks_for_less() {
    assert_eq!(
        proposed("ssh qa -- grep -r --list 'a b'"),
        (
            "vm.exec".into(),
            json!({"profile":"qa","name":"default","argv":["grep","-r","--list","a b"],"deadlineMs":240_000})
        )
    );
    assert_eq!(
        proposed("ssh qa --timeout 1 -- true").1["deadlineMs"],
        1_000
    );
    assert_eq!(
        proposed("ssh --timeout 240 qa -- true").1["deadlineMs"],
        240_000
    );
    for seconds in ["0", "241", "-1", "+5", "1.5", "4294967297", ""] {
        assert_eq!(
            refused(&format!("ssh --timeout '{seconds}' qa -- true")),
            "ssh: --timeout takes whole seconds, 1 to 240\n"
        );
    }
}

#[test]
fn a_piped_command_says_how_much_stdin_fits() {
    let CommandRunOutcome::Proposed { input, .. } = run("ssh qa -- cat", true) else {
        panic!("no proposal");
    };
    assert_eq!(input["stdinPiped"], true);
    assert_eq!(input["stdinBudget"], command::MAX_BYTES - 7);
}

#[test]
fn a_command_that_is_too_long_is_told_to_go_in_a_file() {
    let words = |count: usize| format!("ssh qa -- {}", "x ".repeat(count));
    proposed(&words(command::MAX_ARGV - 2));
    assert_eq!(
        refused(&words(command::MAX_ARGV - 1)),
        "ssh: a command may have 70 words and 24576 bytes; this one has 71 and 73. Put it in a file, scp the file in and run that.\n"
    );
    let bytes = |count: usize| format!("ssh qa -- {}", "x".repeat(count));
    proposed(&bytes(command::MAX_BYTES - 4));
    assert!(refused(&bytes(command::MAX_BYTES - 3)).contains("24577"));
}

#[test]
fn a_copy_goes_either_way() {
    for (line, capability, input) in [
        (
            "scp chat-asset:3 qa/buyer:cart.csv",
            "vm.copy-in",
            json!({"from":"chat-asset:3","profile":"qa","name":"buyer","path":"cart.csv"}),
        ),
        (
            "scp notes/cart.csv qa:",
            "vm.copy-in",
            json!({"from":"notes/cart.csv","profile":"qa","name":"default","path":"cart.csv"}),
        ),
        (
            "scp cart.csv qa:.",
            "vm.copy-in",
            json!({"from":"cart.csv","profile":"qa","name":"default","path":"cart.csv"}),
        ),
        (
            "scp ./a:b 'qa:/tmp/in box/'",
            "vm.copy-in",
            json!({"from":"./a:b","profile":"qa","name":"default","path":"/tmp/in box/a:b"}),
        ),
        (
            "scp -- -a qa:-b",
            "vm.copy-in",
            json!({"from":"-a","profile":"qa","name":"default","path":"-b"}),
        ),
        (
            "scp 'qa/buyer:/artifacts/my clip:2.mp4' .",
            "vm.copy-out",
            json!({"profile":"qa","name":"buyer","path":"/artifacts/my clip:2.mp4","to":"."}),
        ),
        (
            "scp qa:home.png",
            "vm.copy-out",
            json!({"profile":"qa","name":"default","path":"home.png"}),
        ),
    ] {
        assert_eq!(proposed(line), (capability.into(), input), "{line}");
    }
    for (line, told) in [
        (
            "scp chat-asset:3 qa:",
            "a chat file has no name of its own here; give it one, as in qa:cart.csv",
        ),
        ("scp qa:a qa/b:a", "one end must be here"),
        ("scp qa:a chat-asset:3", "leave out the chat-asset"),
        ("scp -r qa:a .", "there is no option -r"),
        ("scp", "usage: scp"),
        ("scp a", "usage: scp"),
        ("scp a b", "usage: scp"),
        ("scp a b qa:", "usage: scp"),
        ("scp qa:", "usage: scp"),
        ("scp qa:dir/ .", "usage: scp"),
        ("scp '' qa:a", "usage: scp"),
    ] {
        let printed = refused(line);
        assert!(printed.contains(told), "{line}: {printed}");
    }
}

#[test]
fn a_login_is_named_beside_the_input_and_once() {
    for line in [
        "ssh --secret drn:secret:vm/token qa -- true",
        "ssh --list --secret drn:secret:vm/token",
        "ssh --stop qa --secret drn:secret:vm/token",
        "scp a qa:b --secret drn:secret:vm/token",
    ] {
        let CommandRunOutcome::Proposed {
            input,
            secret_use: Some(SecretUseProposal::HttpBearer { secret }),
            ..
        } = run(line, false)
        else {
            panic!("{line} names no login");
        };
        assert_eq!(secret.to_string(), SECRET);
        assert!(!input.to_string().contains("drn:"));
    }
    for line in [
        "ssh qa --secret",
        "ssh --secret token qa -- true",
        "ssh --secret drn:example:secret:vm:token qa -- true",
        "ssh --secret drn:secret:vm/a --secret drn:secret:vm/b qa -- true",
    ] {
        assert_eq!(
            refused(line),
            "ssh: --secret requires one bare secret DRN; `ssh --help` lists your logins\n",
            "{line}"
        );
    }
}

const LOGIN: &str = "--precondition persona=drn:secret:site/buyer";

#[test]
fn a_vm_starts_with_the_logins_that_are_named_each_for_its_site() {
    const SITE: &str = "https://pr-12.site.example";
    for (line, expected) in [
        (
            format!("ssh {LOGIN} qa -- pwd"),
            &[("persona", "drn:secret:site/buyer", None)][..],
        ),
        (
            format!("ssh {LOGIN}@{SITE} qa -- pwd"),
            &[("persona", "drn:secret:site/buyer", Some(SITE))],
        ),
        (
            format!(
                "ssh {LOGIN}@{SITE} qa --precondition Slot_2-b=drn:secret:site/seller@https://b.example:8443 -- pwd"
            ),
            &[
                ("persona", "drn:secret:site/buyer", Some(SITE)),
                (
                    "Slot_2-b",
                    "drn:secret:site/seller",
                    Some("https://b.example:8443"),
                ),
            ],
        ),
    ] {
        let preconditions: Vec<_> = expected
            .iter()
            .map(|(name, secret, site)| VmPrecondition {
                name: (*name).into(),
                secret: secret.parse().unwrap(),
                site: site.map(Into::into),
            })
            .collect();
        for (line, expected) in [
            (
                line.replacen("ssh", &format!("ssh --secret {SECRET}"), 1),
                SecretUseProposal::VmPreconditions {
                    secret: SECRET.parse().unwrap(),
                    preconditions: preconditions.clone(),
                },
            ),
            (
                line,
                SecretUseProposal::VmPreconditionsWithDefault { preconditions },
            ),
        ] {
            let CommandRunOutcome::Proposed {
                capability,
                input,
                secret_use,
            } = run(&line, false)
            else {
                panic!("{line} proposes nothing");
            };
            assert_eq!(capability.as_str(), "vm.exec");
            assert!(!input.to_string().contains("drn:"));
            assert_eq!(secret_use, Some(expected), "{line}");
        }
    }
    // After `--` it is the command's.
    assert_eq!(
        proposed("ssh qa -- run --precondition x").1["argv"],
        json!(["run", "--precondition", "x"])
    );
}

#[test]
fn a_refused_precondition_says_everything_to_fix() {
    use command::{
        PRECONDITION_FORM as FORM, PRECONDITION_REPEATED as REPEATED, PRECONDITION_SITE as SITE,
        PRECONDITION_SLOT as SLOT,
    };
    assert_eq!(
        refused(&format!(
            "ssh {LOGIN} --precondition persona=drn:secret:site/seller qa -- pwd"
        )),
        REPEATED
    );
    let long = format!("{}=drn:secret:site/buyer", "a".repeat(256));
    for malformed in [
        "persona",
        "drn:secret:site/buyer",
        "=drn:secret:site/buyer",
        "persona=",
        "persona=buyer",
        "per.sona=drn:secret:site/buyer",
        "../persona=drn:secret:site/buyer",
        &long,
    ] {
        assert_eq!(
            refused(&format!("ssh --precondition {malformed} qa -- pwd")),
            SLOT,
            "{malformed}"
        );
    }
    assert_eq!(refused("ssh --precondition"), SLOT);
    for site in [
        "",
        "pr-12.site.example",
        "http://pr-12.site.example",
        "HTTPS://pr-12.site.example",
        "https://",
        "https://:443",
        "https://pr-12.site.example:",
        "https://pr-12.site.example:https",
        "https://pr-12.site.example/",
        "https://pr-12.site.example/cart",
        "https://pr-12.site.example?key=hidden",
        "https://pr-12.site.example#hidden",
        "https://hidden@pr-12.site.example",
        "https://pr-12.site.example@https://pr-13.site.example",
        // As `ssh --list` shows a family.
        "https://*.site.example",
        "https://pr-12.site.example ",
    ] {
        assert_eq!(
            refused(&format!(
                "ssh --precondition 'persona=drn:secret:site/buyer@{site}' qa -- pwd"
            )),
            SITE,
            "{site}"
        );
    }
    assert!(SITE.contains("SLOT=DRN@https://NAME.site.example"));
    assert_eq!(
        refused(&format!(
            "ssh {LOGIN} {LOGIN}@site.example --precondition persona qa -- pwd"
        )),
        [SLOT, SITE, REPEATED].concat()
    );
    for form in [
        "ssh --list",
        "ssh --stop qa",
        "ssh --close qa",
        "scp a qa:b",
        "scp qa:b",
    ] {
        for secret in [String::new(), format!("--secret {SECRET}")] {
            assert_eq!(refused(&format!("{form} {secret} {LOGIN}")), FORM, "{form}");
        }
    }
}

#[test]
fn the_flags_that_went_are_refused_with_the_usage() {
    for flag in ["--job", "--wait", "--cancel", "--artifacts", "--session"] {
        assert_eq!(
            refused(&format!("ssh {flag} x qa -- true")),
            format!(
                "ssh: there is no option {flag}\nusage: ssh [--timeout SECONDS] [--secret DRN] [--precondition SLOT=DRN[@SITE]]... VM -- COMMAND...\n       ssh --list | --stop VM | --close VM [--secret DRN]\nVM is PROFILE or PROFILE/LABEL. Try 'ssh --help'.\n"
            )
        );
    }
    for line in [
        "ssh",
        "ssh qa",
        "ssh qa --",
        "ssh qa -- ''",
        "ssh -- true",
        "ssh qa travel -- true",
        "ssh --list qa",
        "ssh --list --stop qa",
        "ssh --stop",
        "ssh --close",
        "ssh --stop qa -- true",
        "ssh --timeout 5 --list",
    ] {
        assert!(refused(line).starts_with("usage: ssh"), "{line}");
    }
}

/// An agent's prompt carries each page and cuts it at 2,048 bytes, the alias's own line included.
#[test]
fn each_word_has_a_page_that_reaches_an_agent_whole() {
    let alias = "`scp` runs `ssh --scp`.\n\n";
    for (line, page) in [
        ("ssh --help", command::SSH_HELP),
        ("ssh -h", command::SSH_HELP),
        ("ssh qa --help", command::SSH_HELP),
        ("scp --help", command::SCP_HELP),
        ("scp a -h", command::SCP_HELP),
    ] {
        let CommandRunOutcome::Rendered {
            stdout,
            stderr,
            status: 0,
        } = run(line, false)
        else {
            panic!("{line} shows no page");
        };
        assert_eq!((stdout.as_str(), stderr.as_str()), (page, ""));
        assert!(alias.len() + page.len() <= 2_048);
    }
    for told in [
        "`ssh --list` shows each PROFILE",
        "`ssh --help` lists your logins",
        "If a rule refuses a start, it's final",
        "signs the VM's browser in to SITE",
        "no login page, no file.",
        "Send it at each start, and on a running VM to sign in again or\nas someone else.",
        "If the site refuses, nothing runs.",
    ] {
        assert!(command::SSH_HELP.contains(told), "{told}");
    }
    // A login is in no file of the VM.
    assert!(!command::SSH_HELP.contains("/run/"));
    assert!(!command::SSH_HELP.contains("instructions"));
    assert!(command::SSH_HELP.contains("\n`ffmpeg` and `node` are in the VM too."));
    // After `--` it is the command's.
    assert_eq!(
        proposed("ssh qa -- browse --help").1["argv"],
        json!(["browse", "--help"])
    );
}

#[test]
fn every_line_the_pages_show_runs() {
    let mut shown = 0;
    for page in [command::SSH_HELP, command::SCP_HELP] {
        for line in page.lines().filter_map(|line| line.strip_prefix("  ")) {
            let line = line.split("  ").next().unwrap();
            if line.starts_with("ssh ") || line.starts_with("scp ") {
                assert!(
                    matches!(run(line, false), CommandRunOutcome::Proposed { .. }),
                    "{line}"
                );
                shown += 1;
            }
        }
    }
    assert_eq!(shown, 9);
}
