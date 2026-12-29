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
const LOGIN: &str = "persona=drn:secret:site/buyer@https://pr-12.site.example";

/// Every skill in the repository, by the path the component embeds it under.
fn skills() -> std::io::Result<Vec<(String, String)>> {
    let mut skills = Vec::new();
    for entry in std::fs::read_dir("skills")? {
        let entry = entry?;
        let name = entry.file_name().into_string().map_err(|name| {
            std::io::Error::other(format!("invalid skill directory name: {name:?}"))
        })?;
        let text = std::fs::read_to_string(entry.path().join("SKILL.md"))?;
        skills.push((format!("{name}/SKILL.md"), text));
    }
    skills.sort();
    Ok(skills)
}

fn front_matter(skill: &str) -> Result<Vec<(&str, &str)>, &'static str> {
    let rest = skill.strip_prefix("---\n").ok_or("front matter opens")?;
    let (block, _) = rest.split_once("\n---\n").ok_or("front matter closes")?;
    block
        .lines()
        .map(|line| line.split_once(": ").ok_or("single-line key: value"))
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
    assert_eq!(embedded, skills().expect("read skill files"));
    // The rules below read SKILLS, so it names every one.
    let mut listed = SKILLS.map(|(name, text, _)| (format!("{name}/SKILL.md"), text.to_owned()));
    listed.sort();
    assert_eq!(embedded, listed);
}

#[test]
fn the_front_matter_holds_only_the_skills_name_and_a_description() {
    for (name, text, _) in SKILLS {
        let keys = front_matter(text).expect(name);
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
    // examples/ names no profile; these are its callers, agents, host and
    // authority, plus the profile the repository's own tests use.
    for (name, text, _) in SKILLS {
        // An SVG file has to name its namespace; it is not an address to open.
        let text = text.replace("xmlns=\"http://www.w3.org/2000/svg\"", "");
        for forbidden in [
            "drn:",
            "://",
            "www.",
            "blue-caller",
            "blue-agent",
            "green-caller",
            "green-agent",
            "vm-runner.vm-runner",
            "com.xrl",
            "travel",
            "svc.cluster",
        ] {
            assert!(!text.contains(forbidden), "{name} contains {forbidden:?}");
        }
    }
}

/// An agent finds its VMs and logins by running a command, and no text promises it one.
#[test]
fn the_skills_send_an_agent_to_the_list_and_the_help_and_not_to_its_instructions() {
    for (name, text, _) in SKILLS {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains("`ssh --list` show"), "{name}");
        for gone in ["your instructions", "you may", "--secret"] {
            assert!(!text.to_lowercase().contains(gone), "{name}: {gone:?}");
        }
    }
    let vm = SKILLS[0].1.split_whitespace().collect::<Vec<_>>().join(" ");
    for told in [
        "`ssh --list` shows the VMs there are, the sites each one opens and the login it needs. Not every VM is open to every person or chat. `ssh --help` lists your logins.",
        "If a rule refuses a start, that is final:",
    ] {
        assert!(vm.contains(told), "{told}");
    }
}

/// The login never enters the VM, so an agent that looks for it there finds nothing.
#[test]
fn the_skill_and_the_readme_say_that_a_login_signs_the_browser_in() {
    for (name, text) in [
        ("skill", SKILLS[0].1),
        ("README", include_str!("../README.md")),
    ] {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for told in [
            "signs the VM's browser in to",
            "before the command runs",
            "no login page to fill in and no file to read",
            "ny command can carry",
            "on a running VM too",
            "to become someone else",
            "the command doesn't run",
            "refused (status 401); don't run the same command again: the login was already used",
        ] {
            assert!(text.contains(told), "{name}: {told}");
        }
        assert!(!text.contains("/run/"), "{name}");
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
                    "SLOT=DRN@SITE" => LOGIN.to_owned(),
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
