// SPDX-License-Identifier: GPL-3.0-or-later

//! PAM, which blocks (a wrong password costs two seconds), so everything here
//! runs on a thread of its own. The password and a fingerprint are checked
//! side by side through two services (`data/pam/`): an ordinary login stack
//! may only look at the password once the reader has given up waiting.

use std::ffi::{CStr, CString};
use std::path::Path;

use pam_client2::{Context, ConversationHandler, ErrorCode, Flag};

/// The PAM services of the password check, best first: gniri's own, the
/// password-only stack of Fedora and its relatives (what GDM's password
/// prompt uses there), and the one every system has.
const PASSWORD_SERVICES: [&str; 3] = ["gniri", "password-auth", "login"];
/// The same for the fingerprint check. There is no general fallback:
/// without one of these no finger is asked for.
const FINGERPRINT_SERVICES: [&str; 2] = ["gniri-fingerprint", "fingerprint-auth"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Info(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Granted,
    /// Wrong password, unknown finger, or too many tries.
    Denied,
    /// The check could not be made at all: no such service, no fingerprint
    /// reader, no enrolled finger. Trying again will not help.
    Unavailable(String),
}

pub trait Authenticator: Send + Sync + 'static {
    /// Blocks until PAM has decided. `tell` receives what the modules
    /// say meanwhile.
    fn check(&self, password: &str, tell: &dyn Fn(Message)) -> Outcome;
}

fn service_exists(service: &str) -> bool {
    ["/etc/pam.d", "/usr/lib/pam.d", "/usr/share/pam.d"]
        .iter()
        .any(|directory| Path::new(directory).join(service).is_file())
}

/// The first of `services` that is installed. (A service PAM does not
/// know falls through to `other`, which denies everyone.)
fn installed(services: &[&'static str]) -> Option<&'static str> {
    services
        .iter()
        .copied()
        .find(|service| service_exists(service))
}

pub struct Pam {
    service: &'static str,
    user: String,
}

impl Pam {
    pub fn password(user: &str) -> Self {
        let service = installed(&PASSWORD_SERVICES).unwrap_or(PASSWORD_SERVICES[0]);
        if service != PASSWORD_SERVICES[0] {
            eprintln!(
                "gniri: /etc/pam.d/{} is not installed; checking passwords as the \
                 \"{service}\" service does",
                PASSWORD_SERVICES[0]
            );
        }
        Self {
            service,
            user: user.to_owned(),
        }
    }
}

struct Conversation<'a> {
    /// What a hidden prompt is answered with. `None` answers none.
    password: Option<&'a str>,
    tell: &'a dyn Fn(Message),
}

impl ConversationHandler for Conversation<'_> {
    /// A visible prompt would be for a user name or a one-time code;
    /// neither is asked for on the lock screen.
    fn prompt_echo_on(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        Err(ErrorCode::CONV_ERR)
    }

    fn prompt_echo_off(&mut self, _prompt: &CStr) -> Result<CString, ErrorCode> {
        self.password
            .and_then(|password| CString::new(password).ok())
            .ok_or(ErrorCode::CONV_ERR)
    }

    fn error_msg(&mut self, message: &CStr) {
        (self.tell)(Message::Error(message.to_string_lossy().into_owned()));
    }

    fn text_info(&mut self, message: &CStr) {
        (self.tell)(Message::Info(message.to_string_lossy().into_owned()));
    }
}

fn run(service: &str, user: &str, password: Option<&str>, tell: &dyn Fn(Message)) -> Outcome {
    let conversation = Conversation { password, tell };
    let mut context = match Context::new(service, Some(user), conversation) {
        Ok(context) => context,
        Err(error) => return Outcome::Unavailable(format!("PAM would not start: {error}")),
    };
    match context.authenticate(Flag::NONE) {
        Ok(()) => {
            // Any other service's session is a whole login.
            if service == PASSWORD_SERVICES[0] {
                unlock_keyring(&mut context);
            }
            Outcome::Granted
        }
        Err(error) => match error.code() {
            ErrorCode::AUTHINFO_UNAVAIL
            | ErrorCode::SERVICE_ERR
            | ErrorCode::SYSTEM_ERR
            | ErrorCode::OPEN_ERR
            | ErrorCode::SYMBOL_ERR => Outcome::Unavailable(error.to_string()),
            _ => Outcome::Denied,
        },
    }
}

/// `pam_oo7` hands the password to the keyring when a session opens. A
/// keyring that stays locked must not keep the user out.
fn unlock_keyring(context: &mut Context<Conversation<'_>>) {
    if let Err(error) = context.open_session(Flag::SILENT) {
        eprintln!("gniri: lock: the keyring was not unlocked: {error}");
    }
}

impl Authenticator for Pam {
    fn check(&self, password: &str, tell: &dyn Fn(Message)) -> Outcome {
        run(self.service, &self.user, Some(password), tell)
    }
}

/// Whether a fingerprint check is set up: a PAM service for it is
/// installed. Whether there is a reader and an enrolled finger only shows
/// when [`fingerprint`] is tried.
pub fn fingerprint_configured() -> bool {
    installed(&FINGERPRINT_SERVICES).is_some()
}

/// Waits for a finger on the reader. Blocks until one was read, the
/// module gave up waiting, or it found nothing to read with.
pub fn fingerprint(user: &str, tell: &dyn Fn(Message)) -> Outcome {
    match installed(&FINGERPRINT_SERVICES) {
        Some(service) => run(service, user, None, tell),
        None => Outcome::Unavailable("no PAM service for fingerprints".to_owned()),
    }
}

/// A stand-in that knows one password, for tests of the lock screen. It
/// never touches PAM.
pub struct Fake {
    pub password: String,
}

impl Authenticator for Fake {
    fn check(&self, password: &str, _tell: &dyn Fn(Message)) -> Outcome {
        if password == self.password {
            Outcome::Granted
        } else {
            Outcome::Denied
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stand_in_knows_one_password() {
        let fake = Fake {
            password: "open sesame".to_owned(),
        };
        assert_eq!(fake.check("open sesame", &|_| {}), Outcome::Granted);
        assert_eq!(fake.check("", &|_| {}), Outcome::Denied);
        assert_eq!(fake.check("open sesame ", &|_| {}), Outcome::Denied);
    }

    #[test]
    fn the_first_installed_service_is_used() {
        assert!(!service_exists("gniri-no-such-service"));
        assert_eq!(installed(&["gniri-no-such-service"]), None);
        // Every system with PAM has this one.
        if service_exists("login") {
            assert_eq!(
                installed(&["gniri-no-such-service", "login", "other"]),
                Some("login")
            );
        }
    }

    /// Asks the real PAM, which takes a couple of seconds and writes a
    /// failed attempt to the system's log, so only on request:
    /// `cargo test -p gniri-services -- --ignored real_pam`.
    #[test]
    #[ignore = "asks the system's PAM"]
    fn real_pam_turns_a_wrong_password_down() {
        let user = crate::user::User::current().name;
        let said = std::sync::Mutex::new(Vec::new());
        let outcome = Pam::password(&user).check("not this user's password", &|message| {
            said.lock().unwrap().push(message);
        });
        // Denied, not unavailable: the service exists and could check.
        assert_eq!(outcome, Outcome::Denied, "PAM said: {said:?}");
    }
}
