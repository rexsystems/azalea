//! Telnet (RFC 854) for old switches, routers and serial consoles behind
//! terminal servers. Plain TCP, no encryption, so the host editor says so.
//!
//! The client side of the option dance is kept small: we offer window size
//! (NAWS) and terminal type (TTYPE), accept the server's echo, suppress
//! go-ahead and binary, and refuse everything else.

pub const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const OPT_BINARY: u8 = 0;
const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;

pub const TERMINAL_TYPE: &str = "XTERM-256COLOR";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Data,
    Iac,
    Neg(u8),
    Sb,
    SbIac,
}

pub struct Telnet {
    state: State,
    sb: Vec<u8>,
    /// Options we agreed to do ourselves (WILL sent and accepted).
    local: [bool; 256],
    /// Options we asked the server to do.
    remote: [bool; 256],
    /// Answers we already sent, so a server repeating itself gets no echo
    /// loop.
    sent_local: [Option<bool>; 256],
    sent_remote: [Option<bool>; 256],
    cols: u16,
    rows: u16,
}

/// What came out of a chunk from the server.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Parsed {
    /// Text for the terminal.
    pub data: Vec<u8>,
    /// Bytes to send back (negotiation answers).
    pub reply: Vec<u8>,
}

impl Telnet {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            state: State::Data,
            sb: Vec::new(),
            local: [false; 256],
            remote: [false; 256],
            sent_local: [None; 256],
            sent_remote: [None; 256],
            cols,
            rows,
        }
    }

    /// What we say first: we can send our size and terminal type, and want
    /// the server to stop sending go-aheads.
    pub fn hello(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.offer(OPT_NAWS, &mut out);
        self.offer(OPT_TTYPE, &mut out);
        self.ask(OPT_SGA, &mut out);
        out
    }

    fn offer(&mut self, opt: u8, out: &mut Vec<u8>) {
        if self.sent_local[opt as usize] != Some(true) {
            self.sent_local[opt as usize] = Some(true);
            out.extend([IAC, WILL, opt]);
        }
    }

    fn ask(&mut self, opt: u8, out: &mut Vec<u8>) {
        if self.sent_remote[opt as usize] != Some(true) {
            self.sent_remote[opt as usize] = Some(true);
            out.extend([IAC, DO, opt]);
        }
    }

    fn naws(&self) -> Vec<u8> {
        let mut out = vec![IAC, SB, OPT_NAWS];
        for b in self
            .cols
            .to_be_bytes()
            .into_iter()
            .chain(self.rows.to_be_bytes())
        {
            // A 255 inside a subnegotiation is doubled.
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
        out.extend([IAC, SE]);
        out
    }

    /// The window changed: tell the server when it listens for that.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Vec<u8> {
        self.cols = cols;
        self.rows = rows;
        if self.local[OPT_NAWS as usize] {
            self.naws()
        } else {
            Vec::new()
        }
    }

    /// Typed input to wire bytes: 255 doubled, and a bare CR sent as CR NUL
    /// (RFC 854) unless both sides agreed on binary.
    pub fn encode_input(&self, input: &[u8]) -> Vec<u8> {
        let binary = self.local[OPT_BINARY as usize];
        let mut out = Vec::with_capacity(input.len() + 4);
        for (i, &b) in input.iter().enumerate() {
            match b {
                IAC => out.extend([IAC, IAC]),
                b'\r' if !binary && input.get(i + 1) != Some(&b'\n') => {
                    out.extend([b'\r', 0]);
                }
                _ => out.push(b),
            }
        }
        out
    }

    pub fn parse(&mut self, bytes: &[u8]) -> Parsed {
        let mut p = Parsed::default();
        for &b in bytes {
            self.state = match (self.state, b) {
                (State::Data, IAC) => State::Iac,
                (State::Data, _) => {
                    p.data.push(b);
                    State::Data
                }
                (State::Iac, IAC) => {
                    p.data.push(IAC);
                    State::Data
                }
                (State::Iac, WILL | WONT | DO | DONT) => State::Neg(b),
                (State::Iac, SB) => {
                    self.sb.clear();
                    State::Sb
                }
                // NOP, GA, data mark and friends: nothing to do.
                (State::Iac, _) => State::Data,
                (State::Neg(cmd), opt) => {
                    self.negotiate(cmd, opt, &mut p.reply);
                    State::Data
                }
                (State::Sb, IAC) => State::SbIac,
                (State::Sb, _) => {
                    if self.sb.len() < 1024 {
                        self.sb.push(b);
                    }
                    State::Sb
                }
                (State::SbIac, SE) => {
                    self.subnegotiation(&mut p.reply);
                    State::Data
                }
                (State::SbIac, IAC) => {
                    self.sb.push(IAC);
                    State::Sb
                }
                (State::SbIac, _) => State::Sb,
            };
        }
        p
    }

    fn negotiate(&mut self, cmd: u8, opt: u8, reply: &mut Vec<u8>) {
        let i = opt as usize;
        match cmd {
            // The server asks us to do something.
            DO => {
                let yes = matches!(opt, OPT_NAWS | OPT_TTYPE | OPT_BINARY);
                self.local[i] = yes;
                if self.sent_local[i] != Some(yes) {
                    self.sent_local[i] = Some(yes);
                    reply.extend([IAC, if yes { WILL } else { WONT }, opt]);
                }
                if yes && opt == OPT_NAWS {
                    reply.extend(self.naws());
                }
            }
            DONT => {
                self.local[i] = false;
                if self.sent_local[i] != Some(false) {
                    self.sent_local[i] = Some(false);
                    reply.extend([IAC, WONT, opt]);
                }
            }
            // The server offers to do something.
            WILL => {
                let yes = matches!(opt, OPT_ECHO | OPT_SGA | OPT_BINARY);
                self.remote[i] = yes;
                if self.sent_remote[i] != Some(yes) {
                    self.sent_remote[i] = Some(yes);
                    reply.extend([IAC, if yes { DO } else { DONT }, opt]);
                }
            }
            WONT => {
                self.remote[i] = false;
                if self.sent_remote[i] != Some(false) {
                    self.sent_remote[i] = Some(false);
                    reply.extend([IAC, DONT, opt]);
                }
            }
            _ => {}
        }
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        if self.sb.first() == Some(&OPT_TTYPE) && self.sb.get(1) == Some(&TTYPE_SEND) {
            reply.extend([IAC, SB, OPT_TTYPE, TTYPE_IS]);
            reply.extend(TERMINAL_TYPE.as_bytes());
            reply.extend([IAC, SE]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_passes_and_iac_is_unescaped() {
        let mut t = Telnet::new(80, 24);
        let p = t.parse(&[b'h', b'i', IAC, IAC, b'!']);
        assert_eq!(p.data, vec![b'h', b'i', 255, b'!']);
        assert!(p.reply.is_empty());
    }

    #[test]
    fn accepts_echo_and_answers_once() {
        let mut t = Telnet::new(80, 24);
        let p = t.parse(&[IAC, WILL, OPT_ECHO]);
        assert_eq!(p.reply, vec![IAC, DO, OPT_ECHO]);
        // Repeated offer: no second answer, so no loop.
        assert!(t.parse(&[IAC, WILL, OPT_ECHO]).reply.is_empty());
    }

    #[test]
    fn refuses_unknown_options() {
        let mut t = Telnet::new(80, 24);
        assert_eq!(t.parse(&[IAC, DO, 39]).reply, vec![IAC, WONT, 39]);
        assert_eq!(t.parse(&[IAC, WILL, 39]).reply, vec![IAC, DONT, 39]);
    }

    #[test]
    fn sends_window_size_and_terminal_type() {
        let mut t = Telnet::new(300, 50);
        let hello = t.hello();
        assert!(hello.windows(3).any(|w| w == [IAC, WILL, OPT_NAWS]));
        // Already offered: DO NAWS only brings the size.
        let p = t.parse(&[IAC, DO, OPT_NAWS]);
        assert_eq!(p.reply, vec![IAC, SB, OPT_NAWS, 1, 44, 0, 50, IAC, SE]);
        let p = t.parse(&[IAC, SB, OPT_TTYPE, TTYPE_SEND, IAC, SE]);
        assert!(p.reply.starts_with(&[IAC, SB, OPT_TTYPE, TTYPE_IS]));
        assert!(p.reply.ends_with(b"XTERM-256COLOR\xff\xf0"));
        assert_eq!(
            t.resize(255, 40),
            vec![IAC, SB, OPT_NAWS, 0, 255, 255, 0, 40, IAC, SE]
        );
    }

    #[test]
    fn input_encoding() {
        let t = Telnet::new(80, 24);
        assert_eq!(t.encode_input(b"ls\r"), b"ls\r\0".to_vec());
        assert_eq!(t.encode_input(b"a\r\nb"), b"a\r\nb".to_vec());
        assert_eq!(t.encode_input(&[255]), vec![255, 255]);
    }

    #[test]
    fn sequences_split_across_reads() {
        let mut t = Telnet::new(80, 24);
        assert!(t.parse(&[b'x', IAC]).data == vec![b'x']);
        let p = t.parse(&[WILL, OPT_SGA, b'y']);
        assert_eq!(p.data, vec![b'y']);
        assert_eq!(p.reply, vec![IAC, DO, OPT_SGA]);
    }
}
