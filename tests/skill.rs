//! The embedded Agent Skills: their bytes in the component and their text rules.
use dekopon_broker_host::skills;
use dekopon_core::ProviderId;
use dekopon_provider_sdk::CommandRunOutcome;
use dekopon_provider_sdk::provider;
use dekopon_vm_provider::Vm;
use std::path::PathBuf;

/// Each skill's name, its text and the fewest `ssh` commands it shows.
const SKILLS: [(&str, &str, usize); 2] = [
    ("vm", include_str!("../skills/vm/SKILL.md"), 6),
    (
        "vm-pictures",
        include_str!("../skills/vm-pictures/SKILL.md"),
        5,
    ),
];
const DRN: &str = "drn:secret:vm/token";
const SLOT_DRN: &str = "persona=drn:secret:site/buyer";

fn front_matter(skill: &'static str) -> Vec<(&'static str, &'static str)> {
    let rest = skill.strip_prefix("---\n").expect("front matter opens");
    let (block, _) = rest.split_once("\n---\n").expect("front matter closes");
    block
        .lines()
        .map(|line| line.split_once(": ").expect("single-line key: value"))
        .collect()
}

#[test]
fn the_built_component_carries_each_skill_file_byte_for_byte() {
    let path: PathBuf = std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("build the component with provider-workflows/build.sh first")
        .into();
    let component = std::fs::read(path).expect("component bytes");
    let provider_id: ProviderId = "vm".parse().expect("provider id");
    let files = skills::read(&provider_id, &component).expect("skill sections");
    assert_eq!(files.len(), SKILLS.len(), "no other file is embedded");
    for (name, text, _) in SKILLS {
        let file = files
            .iter()
            .find(|file| file.skill.as_str() == name)
            .unwrap_or_else(|| panic!("{name} is not embedded"));
        assert_eq!(file.path, format!("{name}/SKILL.md"));
        assert_eq!(file.bytes, text.as_bytes(), "{name}");
    }
}

#[test]
fn the_front_matter_holds_only_the_skills_name_and_a_description() {
    for (name, text, _) in SKILLS {
        let keys = front_matter(text);
        assert_eq!(
            keys.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
            ["name", "description"]
        );
        assert_eq!(keys[0].1, name);
        assert!(!keys[1].1.is_empty() && keys[1].1.len() <= 1024, "{name}");
    }
}

#[test]
fn the_skills_name_no_drn_url_or_installation_value() {
    // examples/ names no profile; these are its caller, agent, host and
    // authority, plus the profile the repository's own tests use.
    for (name, text, _) in SKILLS {
        // An SVG file has to name its namespace; it is not an address to open.
        let text = text.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
        for forbidden in [
            "drn:",
            "://",
            "www.",
            "example-caller",
            "example-agent",
            "vm-runner.vm-runner",
            "com.xrl",
            "travel",
            "svc.cluster",
        ] {
            assert!(!text.contains(forbidden), "{name} contains {forbidden:?}");
        }
    }
}

#[test]
fn every_ssh_line_the_skills_show_parses_into_a_proposal() {
    for (name, text, least) in SKILLS {
        let mut seen = 0;
        for line in text.lines() {
            // A script is piped in: `cat <<'JS' | ssh PROFILE -- node -`.
            let (line, piped) = match line.split_once(" | ssh ") {
                Some((_, rest)) => (format!("ssh {rest}"), true),
                None if line.starts_with("ssh ") => (line.to_owned(), false),
                None => continue,
            };
            let words: Vec<String> = shlex::split(&line)
                .unwrap_or_else(|| panic!("{line:?} has unbalanced quotes"))
                .iter()
                .map(|w| match w.as_str() {
                    "PROFILE" => "jail",
                    "DRN" => DRN,
                    "SLOT=DRN" => SLOT_DRN,
                    "ID" => "job-1",
                    other => other,
                })
                .map(String::from)
                .collect();
            match provider::command::<Vm>(&words[1..], piped) {
                CommandRunOutcome::Proposed { .. } => seen += 1,
                other => panic!("{line:?} did not propose: {other:?}"),
            }
        }
        assert!(
            seen >= least,
            "{name}: expected {least} ssh examples, saw {seen}"
        );
    }
}

#[test]
fn the_picture_recipes_never_delete_or_overwrite_a_file() {
    let (_, text, _) = SKILLS[1];
    let runs: Vec<&str> = text.split("ffmpeg -").skip(1).collect();
    assert!(runs.len() >= 3, "the script and both passes: {runs:?}");
    for run in runs {
        assert!(run.starts_with("n ") || run.starts_with("n`"), "{run:?}");
    }
    assert!(!text.contains("rm -"), "nothing is deleted");
    assert!(
        !text.contains("chdir('/artifacts"),
        "frames are written outside /artifacts"
    );
}
