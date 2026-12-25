//! Notices a connection that looks open but goes nowhere: the laptop slept,
//! the Wi-Fi changed, a router forgot about it. TCP can take a quarter of an
//! hour to find out; the user shouldn't have to.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use futures_util::stream::{FuturesUnordered, StreamExt};
use russh::client;
use tokio::time::Instant;

/// How often the clock is looked at.
const TICK: Duration = Duration::from_secs(2);
/// A tick that took this much longer than it should: the computer slept.
const SLEPT: Duration = Duration::from_secs(10);
/// After a longer sleep than this, the connection is most likely gone.
const LONG_SLEEP: Duration = Duration::from_secs(300);
/// Typing without any sign of life from the server for this long is odd.
const NO_ECHO: Duration = Duration::from_secs(10);
/// Keepalive intervals without an answer before the connection counts as dead.
const MISSED: u32 = 3;

/// When the server was last heard from, and when the user last typed.
pub(super) struct Pulse {
    start: Instant,
    /// Milliseconds since `start`.
    heard: AtomicU64,
    /// When the first keystroke went out that nothing came back for. 0: none.
    unanswered: AtomicU64,
}

impl Pulse {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            heard: AtomicU64::new(0),
            unanswered: AtomicU64::new(0),
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// Something came from the server.
    pub fn heard(&self) {
        self.heard.store(self.now(), Ordering::Relaxed);
        self.unanswered.store(0, Ordering::Relaxed);
    }

    /// Something was sent that servers usually answer.
    pub fn typed(&self) {
        let _ = self.unanswered.compare_exchange(
            0,
            self.now().max(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    fn quiet_for(&self) -> Duration {
        Duration::from_millis(
            self.now()
                .saturating_sub(self.heard.load(Ordering::Relaxed)),
        )
    }

    fn no_echo_for(&self) -> Duration {
        match self.unanswered.load(Ordering::Relaxed) {
            0 => Duration::ZERO,
            at => Duration::from_millis(self.now().saturating_sub(at)),
        }
    }

    /// Returns when the server has stopped answering. A server that never
    /// answered a ping is never given up on: some just don't.
    ///
    /// Without a `keepalive` the user asked for silence, so nothing is sent
    /// and this never returns.
    pub async fn watch<H: client::Handler>(
        &self,
        session: &client::Handle<H>,
        keepalive: Option<Duration>,
    ) {
        match keepalive {
            Some(every) => {
                self.watch_with(|| session.send_ping(), every, SystemTime::now)
                    .await
            }
            None => std::future::pending().await,
        }
    }

    async fn watch_with<F, Fut>(&self, ping: F, every: Duration, clock: impl Fn() -> SystemTime)
    where
        F: Fn() -> Fut,
        Fut: std::future::Future,
    {
        let mut pings = FuturesUnordered::new();
        let mut waiting: Option<Waiting> = None;
        let mut answers = Answers::Unknown;
        let mut last_tick = clock();
        loop {
            tokio::select! {
                Some(_) = pings.next() => {
                    self.heard();
                    answers = Answers::Yes;
                    waiting = None;
                    continue;
                }
                _ = tokio::time::sleep(TICK) => {}
            }
            let now = clock();
            let slept = now
                .duration_since(last_tick)
                .unwrap_or_default()
                .saturating_sub(TICK);
            last_tick = now;

            // How long an answer may take, when there is a reason to ask.
            let patience = if slept > LONG_SLEEP {
                // The wait starts over: it was cut short by the sleep.
                waiting = None;
                Some(Duration::from_secs(12))
            } else if slept > SLEPT {
                waiting = None;
                Some(Duration::from_secs(30))
            } else if self.no_echo_for() > NO_ECHO {
                Some(Duration::from_secs(30))
            } else if self.quiet_for() >= every
                || (answers == Answers::Unknown && self.start.elapsed() >= every)
            {
                Some(every * MISSED)
            } else {
                None
            };

            if let Some(wait) = &mut waiting {
                // Anything that arrived since counts: the answer to the ping
                // is in line behind it.
                let silent = self.quiet_for().min(wait.since.elapsed());
                if let Some(patience) = patience {
                    wait.patience = wait.patience.min(silent + patience);
                }
                if silent >= wait.patience {
                    if answers == Answers::Yes {
                        return;
                    }
                    answers = Answers::Never;
                    waiting = None;
                }
            } else if let Some(patience) = patience.filter(|_| answers != Answers::Never) {
                pings.push(ping());
                waiting = Some(Waiting {
                    since: Instant::now(),
                    patience,
                });
            }
        }
    }
}

/// A ping that is on its way.
struct Waiting {
    since: Instant,
    /// How long the server may stay silent.
    patience: Duration,
}

/// What is known about the server and pings.
#[derive(PartialEq)]
enum Answers {
    Unknown,
    Yes,
    Never,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    const EVERY: Duration = Duration::from_secs(30);

    /// A server that answers pings in 50 ms while `alive`.
    fn server(
        alive: &Arc<AtomicBool>,
    ) -> impl Fn() -> futures_util::future::BoxFuture<'static, ()> {
        let alive = alive.clone();
        move || {
            let alive = alive.clone();
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                if !alive.load(Ordering::SeqCst) {
                    std::future::pending::<()>().await;
                }
            })
        }
    }

    /// Seconds until the connection is given up on, or None within an hour.
    async fn given_up(
        pulse: &Pulse,
        ping: impl Fn() -> futures_util::future::BoxFuture<'static, ()>,
        clock: impl Fn() -> SystemTime,
    ) -> Option<u64> {
        let from = Instant::now();
        let watching = pulse.watch_with(ping, EVERY, clock);
        tokio::time::timeout(Duration::from_secs(3600), watching)
            .await
            .ok()
            .map(|_| from.elapsed().as_secs())
    }

    /// A wall clock that follows tokio's paused one.
    fn steady() -> impl Fn() -> SystemTime {
        let (wall, start) = (SystemTime::now(), Instant::now());
        move || wall + start.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_healthy_connection_stays() {
        let alive = Arc::new(AtomicBool::new(true));
        assert_eq!(
            given_up(&Pulse::new(), server(&alive), steady()).await,
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_dead_connection_is_noticed_in_two_minutes() {
        let alive = Arc::new(AtomicBool::new(true));
        let dying = alive.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            dying.store(false, Ordering::SeqCst);
        });
        let secs = given_up(&Pulse::new(), server(&alive), steady())
            .await
            .unwrap();
        assert!((130..=170).contains(&secs), "{secs}");
    }

    #[tokio::test(start_paused = true)]
    async fn typing_into_the_void_is_noticed_sooner() {
        let alive = Arc::new(AtomicBool::new(true));
        let pulse = Arc::new(Pulse::new());
        let (dying, typing) = (alive.clone(), pulse.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            dying.store(false, Ordering::SeqCst);
            typing.typed();
        });
        let secs = given_up(&pulse, server(&alive), steady()).await.unwrap();
        assert!((78..=90).contains(&secs), "{secs}");
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_long_sleep_it_takes_seconds() {
        let alive = Arc::new(AtomicBool::new(true));
        let asleep = Arc::new(AtomicBool::new(false));
        let (dying, sleeping) = (alive.clone(), asleep.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            dying.store(false, Ordering::SeqCst);
            sleeping.store(true, Ordering::SeqCst);
        });
        let steady = steady();
        let clock = move || {
            let hours = if asleep.load(Ordering::SeqCst) { 8 } else { 0 };
            steady() + Duration::from_secs(hours * 3600)
        };
        let secs = given_up(&Pulse::new(), server(&alive), clock)
            .await
            .unwrap();
        assert!((50..=60).contains(&secs), "{secs}");
    }

    #[tokio::test(start_paused = true)]
    async fn servers_that_never_answer_pings_are_left_alone() {
        let silent = Arc::new(AtomicBool::new(false));
        assert_eq!(
            given_up(&Pulse::new(), server(&silent), steady()).await,
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_connection_is_not_given_up_on() {
        // A big download keeps the answer to the ping waiting in line.
        let alive = Arc::new(AtomicBool::new(true));
        let pulse = Arc::new(Pulse::new());
        let (slow, busy) = (alive.clone(), pulse.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(40)).await;
            slow.store(false, Ordering::SeqCst);
            loop {
                busy.typed();
                tokio::time::sleep(Duration::from_secs(5)).await;
                busy.heard();
            }
        });
        assert_eq!(given_up(&pulse, server(&alive), steady()).await, None);
    }
}
