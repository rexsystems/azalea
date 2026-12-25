//! Why a connection failed, in a form the app can act on: each kind has its own
//! way out (wake the machine, type a password, allow old algorithms).

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    /// Nothing answers at that address.
    Unreachable,
    /// The server took none of the ways to sign in that are saved.
    SignIn,
    /// The same, on a server that takes nothing but keys.
    NeedsKey,
    /// The server only speaks algorithms that are off by default.
    OldAlgorithms,
    /// The server's key is not the trusted one, or was turned down.
    ServerKey,
    /// Signed in, but the server gives this account no terminal.
    NoTerminal,
}

impl Trouble {
    /// Whether the same try again could work. Repeating a refused sign-in only
    /// gets the address banned.
    pub fn may_pass(self) -> bool {
        self == Trouble::Unreachable
    }
}

/// An error with its kind. The message is a sentence for people.
#[derive(Debug)]
pub struct Failed {
    pub trouble: Trouble,
    message: String,
}

impl Failed {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(trouble: Trouble, message: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(Self {
            trouble,
            message: message.into(),
        })
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failed {}

pub fn trouble_of(err: &anyhow::Error) -> Option<Trouble> {
    err.downcast_ref::<Failed>().map(|failed| failed.trouble)
}
