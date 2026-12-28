//! The agent's shell with `ssh` in it. The shell runs a script in a process of its own, which is this
//! program started again, so this test has a `main` and no harness.

#[allow(dead_code)] // `commands.rs` uses the rest.
mod support;

use dekopon_process::{Limits, ShellThreads, TreeContext};
use dekopon_shell::{
    CapabilityCallResult, CapabilityInvoker, CommandProposal, Interpreter, RunCall, RunResult,
    Streams,
};
use std::{num::NonZeroU8, process::ExitCode, sync::OnceLock};
use support::{Answer, Lab, TestError, TestResult, executed};

dekopon_shell::script_allocator!();

fn main() -> TestResult<ExitCode> {
    if let Some(code) = dekopon_shell::run_script_process_if_requested(limit_allocator) {
        return Ok(code);
    }
    dekopon_shell::set_worker_executable(std::env::current_exe()?)
        .map_err(|path| format!("worker executable already set, could not set {path:?}"))?;
    tokio::runtime::Runtime::new()?
        .block_on(a_script_branches_on_the_commands_status_and_pipes_its_output())?;
    println!("a_script_branches_on_the_commands_status_and_pipes_its_output ... ok");
    Ok(ExitCode::SUCCESS)
}

/// The agent's shell, with the lab's broker behind its command words.
struct Shell {
    lab: Lab,
    runtime: tokio::runtime::Handle,
    // A shell script can handle a nonzero exit with `||`. It must not hide a lab error.
    failure: OnceLock<TestError>,
}

impl Shell {
    fn failed(&self, cause: TestError) -> CapabilityCallResult {
        let error = self.failure.get_or_init(|| cause);
        CapabilityCallResult::Failed {
            error: error.to_string(),
            detail: None,
        }
    }
}

impl CapabilityInvoker for Shell {
    fn granted(&self) -> Vec<String> {
        Vec::new()
    }

    fn command_words(&self) -> Vec<String> {
        vec!["ssh".into(), "scp".into()]
    }

    fn run(&self, call: RunCall, streams: Streams, _: &TreeContext) -> RunResult {
        let argv: Vec<_> = call.argv.iter().map(ToString::to_string).collect();
        let Streams { stdin, stdout } = streams;
        let ran = match self
            .runtime
            .block_on(self.lab.call(&call.word, &argv, stdin, stdout, None))
        {
            Ok(ran) => ran,
            Err(error) => return RunResult::Returned(self.failed(error)),
        };
        assert_eq!(ran.stdout, "", "a page or a refusal of the grammar");
        RunResult::Returned(match NonZeroU8::new(ran.status) {
            None if ran.stderr.is_empty() => CapabilityCallResult::Succeeded,
            None => CapabilityCallResult::SucceededWithStderr(ran.stderr),
            Some(status) => CapabilityCallResult::Exited {
                status,
                stderr: ran.stderr,
            },
        })
    }

    fn invoke(&self, _: CommandProposal, _: Streams, _: &TreeContext) -> CapabilityCallResult {
        self.failed("every call here is a command word".into())
    }
}

async fn a_script_branches_on_the_commands_status_and_pipes_its_output() -> TestResult {
    let lab = Lab::new(|seen| {
        let request = seen.json()?;
        Ok(Answer::json(
            200,
            match request["argv"][0].as_str().ok_or("missing VM command")? {
                "false" => executed(1, "", ""),
                "cat" => executed(0, request["stdin"].as_str().ok_or("missing cat stdin")?, ""),
                "warn" => executed(0, "", "careful\n"),
                other => return Err(format!("the VM has no {other}").into()),
            },
        ))
    })
    .await?;
    let runtime = tokio::runtime::Handle::current();
    let threads = ShellThreads::new(16, runtime.clone());
    let shell = Shell {
        lab,
        runtime,
        failure: OnceLock::new(),
    };
    let outputs = tokio::task::spawn_blocking(move || {
        let outputs = [
            "ssh a -- false || echo no",
            "printf 'b\\na\\n' | ssh a -- cat | sort",
            "ssh a -- warn && echo yes",
        ]
        .map(|script| {
            Interpreter::new(Limits::default(), threads.clone())
                .run(script, &shell)
                .output
        });
        if let Some(error) = shell.failure.into_inner() {
            return Err(error);
        }
        Ok(outputs)
    })
    .await??;
    // The blank line is the empty stderr of `false`, which the SDK ends with a newline.
    assert_eq!(outputs[0].trim_start_matches('\n'), "no");
    assert_eq!(outputs[1], "a\nb");
    assert_eq!(outputs[2], "careful\nyes");
    Ok(())
}
