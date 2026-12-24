//! VM names, the runner's requests and its answers.

use crate::failure::{Doing, Unmet, VmError};
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{Header, Http, Request, Response, method};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt;

/// The runner's label for a VM named by its profile alone.
const DEFAULT_LABEL: &str = "default";
const ASSET: &str = "chat-asset:";

/// `PROFILE` or `PROFILE/LABEL`; the runner writes `PROFILE.LABEL`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct VmName {
    pub(crate) profile: String,
    pub(crate) label: String,
}

impl VmName {
    pub(crate) fn parse(word: &str) -> Option<Self> {
        let (profile, label) = word.split_once('/').unwrap_or((word, DEFAULT_LABEL));
        Self::new(profile, label)
    }

    pub(crate) fn new(profile: &str, label: &str) -> Option<Self> {
        (is_name(profile) && is_name(label)).then(|| Self {
            profile: profile.to_owned(),
            label: label.to_owned(),
        })
    }

    /// The VM's route on the runner. A name needs no escaping.
    pub(crate) fn route(&self) -> String {
        format!("/v1/sessions/{}.{}", self.profile, self.label)
    }

    pub(crate) fn file_route(&self, path: &str) -> String {
        const QUERY: &AsciiSet = &NON_ALPHANUMERIC
            .remove(b'/')
            .remove(b'-')
            .remove(b'.')
            .remove(b'_')
            .remove(b'~');
        format!(
            "{}/files?path={}",
            self.route(),
            utf8_percent_encode(path, QUERY)
        )
    }
}

impl fmt::Display for VmName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&shown(&self.profile, &self.label))
    }
}

/// A VM's name as every form takes it.
pub(crate) fn shown(profile: &str, label: &str) -> String {
    if label == DEFAULT_LABEL {
        profile.to_owned()
    } else {
        format!("{profile}/{label}")
    }
}

pub(crate) fn is_name(word: &str) -> bool {
    (1..=63).contains(&word.len())
        && !word.starts_with('-')
        && word
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// `chat-asset:N`, a file of this conversation.
pub(crate) fn is_asset(word: &str) -> bool {
    word.strip_prefix(ASSET).is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// The runner behind its owner-set base URL.
pub(crate) struct Runner {
    pub(crate) http: Http,
    pub(crate) base: Base,
}

impl Runner {
    pub(crate) fn request(&self, verb: &str, route: &str) -> Result<Request, VmError> {
        let uri = self.base.join(route).map_err(VmError::Base)?;
        Request::new(verb, uri).map_err(VmError::Request)
    }

    pub(crate) fn send(&self, request: Request, doing: Doing) -> Result<Response, VmError> {
        self.http
            .send(request)
            .map_err(|cause| VmError::Http { doing, cause })
    }

    pub(crate) fn exec(&self, vm: &VmName, body: &Value) -> Result<Executed, VmError> {
        let body = serde_json::to_vec(body).map_err(VmError::Json)?;
        let request = self
            .request(method::POST, &format!("{}/exec", vm.route()))?
            .with_header(json_type()?)
            .with_body(body);
        let response = self.send(request, Doing::Run)?;
        match serde_json::from_slice(&response.body) {
            Ok(Answer::Executed(executed)) => Ok(executed),
            Ok(Answer::NotExecuted(_) | Answer::Unknown { .. }) | Err(_) => {
                Err(refusal(response.status, &response.body, vm, Doing::Run))
            }
        }
    }
}

fn json_type() -> Result<Header, VmError> {
    Header::text("content-type", "application/json").map_err(VmError::Request)
}

/// What the runner says about a command or a copy.
#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
enum Answer {
    Executed(Executed),
    NotExecuted(NotExecuted),
    Unknown { message: String },
}

/// A command that ran to its end or its limit.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Executed {
    /// Negative when a signal ended the command.
    pub(crate) exit_code: i32,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) truncated: bool,
    pub(crate) timed_out: bool,
}

#[derive(Deserialize)]
struct NotExecuted {
    reason: String,
    message: Option<String>,
    #[serde(default)]
    preconditions: Vec<Unmet>,
}

#[derive(Deserialize)]
struct Unauthorized {
    reason: String,
}

/// The runner's refusal of a command or a copy, in its own words where it has any.
pub(crate) fn refusal(status: u16, body: &[u8], vm: &VmName, doing: Doing) -> VmError {
    match serde_json::from_slice(body) {
        Ok(Answer::NotExecuted(refused)) if refused.reason == "quota" => VmError::NoRoom {
            doing,
            message: match refused.message {
                Some(message) => all_vms_shown(&message),
                None => "there is no room for another VM; `ssh --list` shows yours".to_owned(),
            },
        },
        Ok(Answer::NotExecuted(refused)) => VmError::Refused {
            doing,
            reason: refused.reason,
            message: refused.message.map(|message| vm_shown(&message, vm)),
            unmet: refused.preconditions,
        },
        Ok(Answer::Unknown { message }) => VmError::Unknown {
            doing,
            message: vm_shown(&message, vm),
        },
        Ok(Answer::Executed(_)) | Err(_) => unexpected(status, body, doing),
    }
}

/// An answer outside the runner's contract for the route, or a refused login.
pub(crate) fn unexpected(status: u16, body: &[u8], doing: Doing) -> VmError {
    if status == 401
        && let Ok(Unauthorized { reason }) = serde_json::from_slice(body)
    {
        return VmError::Unauthorized { doing, reason };
    }
    VmError::Unexpected {
        doing,
        status,
        body: String::from_utf8_lossy(body).chars().take(200).collect(),
    }
}

pub(crate) fn json<T: DeserializeOwned>(response: &Response) -> Result<T, VmError> {
    if response.status != 200 {
        return Err(unexpected(response.status, &response.body, Doing::Session));
    }
    serde_json::from_slice(&response.body).map_err(VmError::Json)
}

/// The runner's `profile.label` for this VM, as `ssh` and `scp` take it. Only this one name, for a
/// sentence can also hold a file's name.
pub(crate) fn vm_shown(message: &str, vm: &VmName) -> String {
    let runners = format!("{}.{}", vm.profile, vm.label);
    renamed(message, |name| (name == runners).then(|| vm.to_string()))
}

/// Every `profile.label` of a budget refusal, which names VMs and no files.
fn all_vms_shown(message: &str) -> String {
    renamed(message, |name| {
        let (profile, label) = name.split_once('.')?;
        (!profile.is_empty() && is_name(label)).then(|| shown(profile, label))
    })
}

/// `message` with each word that `rename` knows, whatever punctuation is around it, replaced.
fn renamed(message: &str, rename: impl Fn(&str) -> Option<String>) -> String {
    message
        .split(' ')
        .map(|word| {
            let name = word.trim_matches(['.', ',', ';', ':', '(', ')', '"', '\'', '`']);
            let name = name.strip_suffix("'s").unwrap_or(name);
            match rename(name) {
                Some(new) => word.replacen(name, &new, 1),
                None => word.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
