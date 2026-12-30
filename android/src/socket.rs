//! The persistent connection to the relay, and the one place that decides whether to poll.
//!
//! The app used to learn about a message only when a timer asked the relay, which is why a message
//! could sit unseen for the length of a tick. The socket inverts that: the relay tells this phone
//! the moment something is stored, and the app pulls then. The socket carries no message, no body
//! and no key - one JSON line saying "there is something new" - so a fault here can only make the
//! app ask sooner or later, never change what it can see.
//!
//! Two rules hold this together:
//!
//! - **One place decides polling.** [`polling_needed`] is the only thing the pull timer asks. While
//!   the socket is up the timer does nothing at all; when the socket drops, the drop path pulls
//!   immediately so nothing waits for a tick, and the timer takes over again.
//! - **Every state change is one line in the log.** Connected, dropped and why, every retry with its
//!   delay. A person reading the log can tell which path delivered a message and why the socket was
//!   not the one that did.
//!
//! The loop is deliberately reconnecting forever: a phone loses the network for hours at a time and
//! there is no moment at which "give up" would be right. The backoff caps at a minute, which keeps
//! a recovered network noticed quickly without hammering the relay in between.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::state::AppState;
use crate::ws;

/// Whether the socket is up right now. The pull timer reads this; nothing else writes it.
static CONNECTED: AtomicBool = AtomicBool::new(false);

/// Guards against a second connection loop, which would double every nudge.
static STARTED: AtomicBool = AtomicBool::new(false);

/// How long the socket waits in silence before it asks the relay to prove the path is alive.
///
/// Forty-five seconds, not two minutes: his log showed every probe after two minutes of silence
/// failing with `Software caused connection abort`, because by then the connection had already been
/// closed underneath the app and the write went into a dead socket. A probe inside the window keeps
/// the connection alive and, when it fails, fails early enough to reconnect before a message needs
/// it. The relay answers the probe at its edge, so this costs nothing on either side.
const IDLE_BEFORE_PING: Duration = Duration::from_secs(45);

/// How long the relay has to answer that ping before the connection is called dead.
const PONG_WAIT: Duration = Duration::from_secs(20);

/// Reconnect delays, in seconds, in order. The last one repeats.
const BACKOFF: [u64; 7] = [1, 2, 4, 8, 16, 30, 60];

/// How long to wait before looking again when there is no paired account to connect for.
const NO_ACCOUNT_WAIT: Duration = Duration::from_secs(15);

/// Whether the pull timer should ask the relay on its own.
///
/// False while the socket is connected: the socket is telling the app when to pull, and a timer
/// asking in parallel would be the same work twice.
pub fn polling_needed() -> bool {
    !CONNECTED.load(Ordering::SeqCst)
}

/// Start the connection loop. Safe to call more than once; only the first call starts it.
pub fn start(shared: Arc<Mutex<AppState>>) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("relay-socket".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    note(&format!("socket: no runtime for the socket: {error}"));
                    return;
                }
            };
            runtime.block_on(run(shared));
        });
    if let Err(error) = spawned {
        note(&format!("socket: could not start the connection loop: {error}"));
    }
}

/// Everything the loop needs to open one socket.
struct Target {
    account_id: String,
    relay_url: String,
    host: String,
    path: String,
    token: String,
}

/// The account this device connects for: the first paired account that is not sample data.
///
/// One connection is enough for this app's shape - a person with their own accounts, all on one
/// relay - and the relay's socket is per account. If a second paired account ever needs its own
/// socket, this is the function that becomes a list.
fn target(shared: &Arc<Mutex<AppState>>) -> Option<Target> {
    let state = shared.lock().ok()?;
    let record = state
        .sessions
        .values()
        .map(|session| &session.record)
        .find(|record| !crate::relay::is_sample(record))?;
    let host = record
        .relay_url
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    Some(Target {
        account_id: record.account_id.clone(),
        relay_url: record.relay_url.clone(),
        host,
        path: format!("/v1/accounts/{}/socket", record.account_id),
        token: record.device_token.clone(),
    })
}

async fn run(shared: Arc<Mutex<AppState>>) {
    note("socket: the connection loop is running");
    let mut attempt = 0usize;
    let mut connected_account: Option<String> = None;
    let mut said_no_account = false;

    loop {
        let Some(target) = target(&shared) else {
            if !said_no_account {
                note("socket: no paired account yet, waiting");
                said_no_account = true;
            }
            tokio::time::sleep(NO_ACCOUNT_WAIT).await;
            continue;
        };
        said_no_account = false;

        if connected_account.as_deref() != Some(target.account_id.as_str()) {
            note(&format!(
                "socket: account {} at {}",
                short(&target.account_id),
                target.host
            ));
            connected_account = Some(target.account_id.clone());
            attempt = 0;
        }

        // The service is what keeps the process alive with the app closed, so it is asked for on
        // every pass: the first pass may have run before an account existed, and Android may have
        // taken the service away since.
        if let Err(error) = crate::foreground::ensure_started() {
            note(&format!("socket: the foreground service was not started: {error}"));
        }

        if attempt > 0 {
            let delay = BACKOFF[(attempt - 1).min(BACKOFF.len() - 1)];
            note(&format!("socket: attempt {attempt} failed, retrying in {delay}s"));
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }

        note(&format!(
            "socket: connecting to {} (attempt {})",
            target.host,
            attempt + 1
        ));
        match ws::Socket::connect(&target.relay_url, &target.path, &target.token).await {
            Ok(mut socket) => {
                set_connected(true);
                note("socket: connected; the pull timer stops asking and the socket decides when to pull");
                let ended = serve(&mut socket, &shared).await;
                set_connected(false);
                match ended {
                    Ok(()) => note("socket: closed by the relay"),
                    Err(error) => note(&format!("socket: dropped: {error}")),
                }
                note("socket: the pull timer is asking again; pulling once now so nothing waits for a tick");
                crate::app::sync_from_socket("socket-drop");
                // A drop counts as one failed attempt, so the first retry waits a second rather
                // than reconnecting in a tight loop against a relay that just closed us.
                attempt = 1;
            }
            Err(error) => {
                attempt += 1;
                note(&format!("socket: connect failed: {error}"));
            }
        }
    }
}

/// Read from one open socket until it ends, pulling whenever the relay says something arrived.
async fn serve(socket: &mut ws::Socket, shared: &Arc<Mutex<AppState>>) -> Result<(), String> {
    loop {
        match socket.read(IDLE_BEFORE_PING).await? {
            ws::Read::Text(text) => handle(&text, shared).await,
            ws::Read::Pong => {}
            ws::Read::Idle => {
                note("socket: 45 seconds of silence, asking the relay to prove the path");
                socket.ping().await?;
                match socket.read(PONG_WAIT).await? {
                    ws::Read::Idle => return Err("no answer to a ping within 20s".to_owned()),
                    ws::Read::Pong => {}
                    ws::Read::Text(text) => handle(&text, shared).await,
                }
            }
        }
    }
}

/// Act on one line from the relay.
async fn handle(text: &str, shared: &Arc<Mutex<AppState>>) {
    let line = text.trim();
    if line == "pong" {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        note(&format!(
            "socket: the relay sent {} bytes that are not JSON, ignored",
            line.len()
        ));
        return;
    };
    match value.get("type").and_then(|kind| kind.as_str()).unwrap_or("") {
        "ready" => note("socket: the relay says the connection is ready"),
        "event" => {
            let channel = value
                .get("channel")
                .and_then(|channel| channel.as_str())
                .unwrap_or("unknown");
            let sequence = value
                .get("sequence")
                .and_then(|sequence| sequence.as_i64())
                .unwrap_or(-1);
            let started = std::time::Instant::now();
            // The event itself, when the relay sent it. A relay that sends only the number - an
            // older one - falls through to the pull below, which is what this app did before.
            match serde_json::from_value::<crate::relay::SocketEvent>(value.clone()) {
                Ok(event) => {
                    let account = match target(shared) {
                        Some(target) => target.account_id,
                        None => {
                            note("socket: an event arrived with no paired account, ignored");
                            return;
                        }
                    };
                    match crate::relay::apply_socket_event(shared.clone(), &account, event).await {
                        Ok(true) => {
                            note(&format!(
                                "socket: {channel}#{sequence} stored from the socket in {}ms, without a pull",
                                started.elapsed().as_millis()
                            ));
                            crate::app::refresh_on_ui("socket", Some(started));
                        }
                        Ok(false) => {
                            note(&format!(
                                "socket: {channel}#{sequence} changed nothing here; the pull below reconciles it"
                            ));
                        }
                        Err(error) => {
                            note(&format!(
                                "socket: {channel}#{sequence} could not be applied ({error}); the pull below reconciles it"
                            ));
                        }
                    }
                }
                Err(error) => {
                    note(&format!(
                        "socket: {channel}#{sequence} came without a usable envelope ({error}); pulling instead"
                    ));
                }
            }
            // The pull still runs, and it is what reconciles anything this device could not open.
            // It no longer decides when the row appears.
            crate::app::sync_from_socket("socket");
        }
        other => note(&format!(
            "socket: the relay said {other:?}, which this app does not use"
        )),
    }
}

fn set_connected(connected: bool) {
    CONNECTED.store(connected, Ordering::SeqCst);
}

/// The first eight characters of an account id: enough to tell two apart in a log, not the whole id.
fn short(account_id: &str) -> &str {
    account_id.get(..8).unwrap_or(account_id)
}

fn note(line: &str) {
    crate::bootlog::note(line);
}
