//! The persistent connections to the relay, and the one place that decides whether to poll.
//!
//! The app used to learn about a message only when a timer asked the relay, which is why a message
//! could sit unseen for the length of a tick. The socket inverts that: the relay tells this phone
//! the moment something is stored, and the app shows it then. The relay's nudge carries the sealed
//! event, which the app opens with the same call a pull uses; a relay that sends only the sequence
//! is still understood, and then the pull fetches it.
//!
//! Three rules hold this together:
//!
//! - **One loop per account.** The relay's socket is per account, so a device with two accounts
//!   needs two connections. One loop for "the first account" was the bug: it picked whichever
//!   account the session map happened to hand back, so half the time the socket was watching an
//!   account that was not the one receiving messages, and nothing was ever nudged.
//! - **One place decides polling.** [`polling_needed`] is the only thing the pull timer asks. It is
//!   false only while every eligible account has its own socket up; if any account has none, the
//!   timer asks as it always did.
//! - **Every state change is one line in the log**, naming the account. Connected, dropped and why,
//!   every retry with its delay. A person reading the log can tell which account was watched, which
//!   path delivered a message, and why the socket was not the one that did.
//!
//! The loops are deliberately reconnecting forever: a phone loses the network for hours at a time
//! and there is no moment at which "give up" would be right. The backoff caps at a minute, which
//! keeps a recovered network noticed quickly without hammering the relay in between.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::state::AppState;
use crate::ws;

/// Which accounts have a socket up right now, by account id.
///
/// A map rather than one flag, because each account is its own connection: one account's socket
/// being down is a reason for the timer to ask, whatever the others are doing.
static CONNECTED: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// Guards against a second supervisor, which would double every connection and every nudge.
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

/// How often the supervisor looks for an account it has not started a loop for yet.
///
/// Pairing happens while the app is running, so a new account has to be picked up without a restart.
const NEW_ACCOUNT_SCAN: Duration = Duration::from_secs(10);

/// Whether the pull timer should ask the relay on its own.
///
/// False only when every paired account has its socket up: the sockets are then telling the app when
/// to pull, and a timer asking in parallel would be the same work twice. True when there are no
/// accounts yet, when any account has no socket, and when the registry cannot be read at all.
pub fn polling_needed() -> bool {
    match CONNECTED.lock() {
        Ok(map) => map.is_empty() || map.values().any(|up| !up),
        Err(_) => true,
    }
}

/// Start one connection loop per paired account. Safe to call more than once.
pub fn start(shared: Arc<Mutex<AppState>>) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("relay-socket".to_owned())
        .spawn(move || {
            note("socket: the connection supervisor is running");
            let mut started: Vec<String> = Vec::new();
            loop {
                // Sorted by account id, so the order is the same on every start and a log from one
                // run can be read against a log from another.
                for target in targets(&shared) {
                    if started.iter().any(|id| id == &target.account_id) {
                        continue;
                    }
                    let account = target.account_id.clone();
                    let label = short(&account).to_owned();
                    let label_for_log = label.clone();
                    let account_for_retry = account.clone();
                    let shared = shared.clone();
                    started.push(account.clone());
                    let thread = std::thread::Builder::new()
                        .name(format!("relay-socket-{label}"))
                        .spawn(move || {
                            let runtime = match tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build()
                            {
                                Ok(runtime) => runtime,
                                Err(error) => {
                                    note(&format!(
                                        "socket: {label} has no runtime, no socket for it: {error}"
                                    ));
                                    return;
                                }
                            };
                            runtime.block_on(run_account(shared, account));
                        });
                    match thread {
                        Ok(_) => note(&format!(
                            "socket: {label_for_log} has its own connection loop"
                        )),
                        Err(error) => {
                            // Nothing was started, so forget it and try again on the next scan.
                            started.retain(|id| id != &account_for_retry);
                            note(&format!(
                                "socket: {label_for_log} could not get a thread, will try again: {error}"
                            ));
                        }
                    }
                }
                std::thread::sleep(NEW_ACCOUNT_SCAN);
            }
        });
    if let Err(error) = spawned {
        note(&format!("socket: could not start the supervisor: {error}"));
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

impl Target {
    fn of(record: &crate::vault::SessionRecord) -> Target {
        let host = record
            .relay_url
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        Target {
            account_id: record.account_id.clone(),
            relay_url: record.relay_url.clone(),
            host,
            path: format!("/v1/accounts/{}/socket", record.account_id),
            token: record.device_token.clone(),
        }
    }
}

/// Every account this device should hold a socket for, in a fixed order.
fn targets(shared: &Arc<Mutex<AppState>>) -> Vec<Target> {
    let Ok(state) = shared.lock() else {
        return Vec::new();
    };
    let mut targets: Vec<Target> = state
        .sessions
        .values()
        .filter(|session| !crate::relay::is_sample(&session.record))
        .map(|session| Target::of(&session.record))
        .collect();
    targets.sort_by(|left, right| left.account_id.cmp(&right.account_id));
    targets
}

/// One account's socket details, read fresh each pass so a re-pairing is picked up.
fn target_for(shared: &Arc<Mutex<AppState>>, account_id: &str) -> Option<Target> {
    let state = shared.lock().ok()?;
    let session = state.sessions.get(account_id)?;
    if crate::relay::is_sample(&session.record) {
        return None;
    }
    Some(Target::of(&session.record))
}

async fn run_account(shared: Arc<Mutex<AppState>>, account_id: String) {
    let label = short(&account_id).to_owned();
    let mut attempt = 0usize;
    let mut said_nothing = false;

    loop {
        let Some(target) = target_for(&shared, &account_id) else {
            if !said_nothing {
                note(&format!("socket: {label} is not paired any more, its loop waits"));
                said_nothing = true;
                set_connected(&account_id, false);
            }
            tokio::time::sleep(NO_ACCOUNT_WAIT).await;
            continue;
        };
        said_nothing = false;

        // The service is what keeps the process alive with the app closed, so it is asked for on
        // every pass: the first pass may have run before an account existed, and Android may have
        // taken the service away since.
        if let Err(error) = crate::foreground::ensure_started() {
            note(&format!("socket: the foreground service was not started: {error}"));
        }

        if attempt > 0 {
            let delay = BACKOFF[(attempt - 1).min(BACKOFF.len() - 1)];
            note(&format!(
                "socket: {label} attempt {attempt} failed, retrying in {delay}s"
            ));
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }

        note(&format!(
            "socket: {label} connecting to {} (attempt {})",
            target.host,
            attempt + 1
        ));
        match ws::Socket::connect(&target.relay_url, &target.path, &target.token).await {
            Ok(mut socket) => {
                set_connected(&account_id, true);
                note(&format!(
                    "socket: {label} connected; the pull timer stops asking while every account is up"
                ));
                let ended = serve(&mut socket, &shared, &account_id).await;
                set_connected(&account_id, false);
                match ended {
                    Ok(()) => note(&format!("socket: {label} closed by the relay")),
                    Err(error) => note(&format!("socket: {label} dropped: {error}")),
                }
                note(&format!(
                    "socket: {label} is down; pulling once now so nothing waits for a tick"
                ));
                crate::app::sync_from_socket("socket-drop");
                // A drop counts as one failed attempt, so the first retry waits a second rather
                // than reconnecting in a tight loop against a relay that just closed us.
                attempt = 1;
            }
            Err(error) => {
                attempt += 1;
                note(&format!("socket: {label} connect failed: {error}"));
            }
        }
    }
}

/// Read from one open socket until it ends, showing whatever the relay says arrived.
async fn serve(
    socket: &mut ws::Socket,
    shared: &Arc<Mutex<AppState>>,
    account_id: &str,
) -> Result<(), String> {
    let label = short(account_id).to_owned();
    loop {
        match socket.read(IDLE_BEFORE_PING).await? {
            ws::Read::Text(text) => handle(&text, shared, account_id).await,
            ws::Read::Pong => {}
            ws::Read::Idle => {
                note(&format!(
                    "socket: {label} 45 seconds of silence, asking the relay to prove the path"
                ));
                socket.ping().await?;
                match socket.read(PONG_WAIT).await? {
                    ws::Read::Idle => {
                        return Err("no answer to a ping within 20s".to_owned());
                    }
                    ws::Read::Pong => {}
                    ws::Read::Text(text) => handle(&text, shared, account_id).await,
                }
            }
        }
    }
}

/// Act on one line from the relay.
async fn handle(text: &str, shared: &Arc<Mutex<AppState>>, account_id: &str) {
    let label = short(account_id).to_owned();
    let line = text.trim();
    if line == "pong" {
        return;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        note(&format!(
            "socket: {label} the relay sent {} bytes that are not JSON, ignored",
            line.len()
        ));
        return;
    };
    match value.get("type").and_then(|kind| kind.as_str()).unwrap_or("") {
        "ready" => note(&format!("socket: {label} the relay says the connection is ready")),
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
                Ok(event) => match crate::relay::apply_socket_event(shared.clone(), account_id, event).await {
                    Ok(Some(thread)) => {
                        note(&format!(
                            "socket: {label} {channel}#{sequence} stored from the socket in {}ms, without a pull",
                            started.elapsed().as_millis()
                        ));
                        crate::app::refresh_on_ui("socket", Some(started));
                        // The row is on the glass; its picture starts now rather than at the next
                        // time he opens the conversation.
                        crate::app::fetch_media_for_open_thread("socket");
                        // On screen in front of him is read. A badge for a message he watched arrive
                        // would be the app telling him about something he has already seen.
                        crate::app::read_if_visible(thread);
                    }
                    Ok(None) => note(&format!(
                        "socket: {label} {channel}#{sequence} changed nothing here; the pull below reconciles it"
                    )),
                    Err(error) => note(&format!(
                        "socket: {label} {channel}#{sequence} could not be applied ({error}); the pull below reconciles it"
                    )),
                },
                Err(error) => note(&format!(
                    "socket: {label} {channel}#{sequence} came without a usable envelope ({error}); pulling instead"
                )),
            }
            // The pull still runs, and it is what reconciles anything this device could not open.
            // It no longer decides when the row appears.
            crate::app::sync_from_socket("socket");
        }
        other => note(&format!(
            "socket: {label} the relay said {other:?}, which this app does not use"
        )),
    }
}

fn set_connected(account_id: &str, connected: bool) {
    if let Ok(mut map) = CONNECTED.lock() {
        map.insert(account_id.to_owned(), connected);
    }
}

/// The first eight characters of an account id: enough to tell two apart in a log, not the whole id.
fn short(account_id: &str) -> &str {
    account_id.get(..8).unwrap_or(account_id)
}

fn note(line: &str) {
    crate::bootlog::note(line);
}
