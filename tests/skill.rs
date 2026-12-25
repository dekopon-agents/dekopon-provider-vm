//! The embedded Agent Skills: their bytes in the component and their text rules.
use dekopon_broker_host::skills;
use dekopon_core::ProviderId;
use dekopon_provider_sdk::CommandRunOutcome;
use dekopon_provider_sdk::provider::{self, Provider as _};
use dekopon_vm_provider::Vm;
use std::path::PathBuf;

/// Each skill's name, its text and the fewest `ssh` and `scp` commands it shows.
const SKILLS: [(&str, &str, usize); 2] = [
    ("vm", include_str!("../skills/vm/SKILL.md"), 6),
    (
        "vm-pictures",
        include_str!("../skills/vm-pictures/SKILL.md"),
        5,
    ),
];
/// `browse --help` as vm-runner's `images/guest/browse` has it; CI compares the two.
const BROWSE_HELP: &str = include_str!("fixtures/browse-help.txt");
const DRN: &str = "drn:secret:vm/token";
const SLOT_DRN: &str = "persona=drn:secret:site/buyer";

/// Every skill in the repository, by the path the component embeds it under.
fn skills() -> Vec<(String, String)> {
    let mut skills: Vec<_> = std::fs::read_dir("skills")
        .expect("skills/")
        .map(|entry| {
            let name = entry.expect("a skill").file_name().into_string().unwrap();
            let path = format!("{name}/SKILL.md");
            let text = std::fs::read_to_string(format!("skills/{path}")).expect("SKILL.md");
            (path, text)
        })
        .collect();
    skills.sort();
    skills
}

fn front_matter(skill: &'static str) -> Vec<(&'static str, &'static str)> {
    let rest = skill.strip_prefix("---\n").expect("front matter opens");
    let (block, _) = rest.split_once("\n---\n").expect("front matter closes");
    block
        .lines()
        .map(|line| line.split_once(": ").expect("single-line key: value"))
        .collect()
}

#[test]
fn the_built_component_carries_every_skill_byte_for_byte() {
    let path: PathBuf = std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("build the component with provider-workflows/build.sh first")
        .into();
    let component = std::fs::read(path).expect("component bytes");
    let provider_id: ProviderId = "vm".parse().expect("provider id");
    let mut embedded: Vec<_> = skills::read(&provider_id, &component)
        .expect("skill sections")
        .into_iter()
        .map(|file| (file.path, String::from_utf8(file.bytes).expect("text")))
        .collect();
    embedded.sort();
    assert_eq!(embedded, skills());
    // The rules below read SKILLS, so it names every one.
    let mut listed = SKILLS.map(|(name, text, _)| (format!("{name}/SKILL.md"), text.to_owned()));
    listed.sort();
    assert_eq!(embedded, listed);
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
fn every_ssh_and_scp_line_the_skills_show_parses_into_a_proposal() {
    for (name, text, least) in SKILLS {
        let mut seen = 0;
        for line in text.lines() {
            // A script is piped in: `cat <<'JS' | ssh PROFILE -- node -`.
            let (line, piped) = match line.split_once(" | ssh ") {
                Some((_, rest)) => (format!("ssh {rest}"), true),
                None => (line.to_owned(), false),
            };
            // `scp` runs `ssh` with this word in front.
            let front: &[&str] = match line.split(' ').next() {
                Some("ssh") => &[],
                Some("scp") => Vm::ALIASES[0].args,
                _ => continue,
            };
            let words = shlex::split(&line)
                .unwrap_or_else(|| panic!("{name}: {line:?} has unbalanced quotes"));
            let argv: Vec<_> = front
                .iter()
                .map(|word| (*word).to_owned())
                .chain(words[1..].iter().map(|word| match word.as_str() {
                    "DRN" => DRN.to_owned(),
                    "SLOT=DRN" => SLOT_DRN.to_owned(),
                    word => word.replace("PROFILE", "jail"),
                }))
                .collect();
            match provider::command::<Vm>(&argv, piped) {
                CommandRunOutcome::Proposed { .. } => seen += 1,
                other => panic!("{name}: {line:?} did not propose: {other:?}"),
            }
        }
        assert!(
            seen >= least,
            "{name}: expected {least} commands, saw {seen}"
        );
    }
}

/// An agent starts a VM only to read this list when the skill lacks it.
#[test]
fn the_skill_lists_the_commands_of_browse_as_its_help_does() {
    let commands = |text: &'static str| {
        text.lines()
            .filter(|line| line.starts_with("browse "))
            .collect::<Vec<_>>()
    };
    assert!(commands(BROWSE_HELP).len() > 10, "the help has moved");
    assert_eq!(commands(SKILLS[0].1), commands(BROWSE_HELP));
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
