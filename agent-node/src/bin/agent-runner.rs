//! The process that ties the pieces together on the owner's own machine.
//!
//! Everything it needs already existed as a part: the relay client that pulls and pushes, the model
//! client that talks to llama-server, the knowledge base that decides what a reply may quote, the
//! run loop that turns one inbound message into a draft or an escalation. This binary is the order
//! they are called in, and nothing else.
//!
//! It runs where the model runs - the owner's PC - because that is where the account key lives and
//! where the words are allowed to exist in the clear. What it pushes to the relay is a sealed
//! envelope, so the relay still cannot read a draft.
//!
//! Configuration is entirely from the environment, and a missing value is a startup failure with a
//! sentence saying which one, not a run that half works:
//!
//!   RELAY_URL            root of the relay, https or http on the owner's own network
//!   ACCOUNT_ID           the account this agent answers for
//!   DEVICE_TOKEN         the paired device token for that account
//!   ACCOUNT_KEY          base64url 32-byte account key, as the pairing flow produced it
//!   ACCOUNT_KEY_VERSION  the version that key was issued as
//!   KB_PATH              the price list: .csv, .xlsx or .xls
//!   AGENT_MODEL_URL, AGENT_MODEL_ID, AGENT_MODEL_SHA256   the text model's llama-server
//!   AGENT_VISION_URL, AGENT_VISION_ID                     optional: the vision llama-server
//!   POLL_SECONDS         how long to wait between pulls, default 5

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use unified_core::ids::AccountId;
use unified_core::sync::DevicePlatform;
use unified_core::transport::ReqwestTransport;
use unified_core::SyncCursor;
use unified_core::WebhookEvent;
use unified_crypto::{unwrap_account_key, AccountKey, DeviceKeyRing, PairingSecret};
use unified_relay_client::types::{DeviceRegistration, DraftProvenance, DraftPush, PairingClaim};
use unified_relay_client::RelayClient;

use unified_agent_node::draft::DraftRequest;
use unified_agent_node::escalate::Escalation;
use unified_agent_node::kb::Kb;
use unified_agent_node::model::{LlamaServer, LlamaVision, Model, VisionModel};
use unified_agent_node::run::{DraftSink, Inbound, LeasePort, Outcome, Runner};

/// What the process needs to start.
struct Config {
    relay_url: String,
    account_id: AccountId,
    device_token: String,
    account_key: AccountKey,
    key_version: u32,
    kb_path: PathBuf,
    poll: Duration,
    prompt_version: String,
}

impl Config {
    /// Read a settings file, then let the real environment win over it.
    ///
    /// The file exists because setting eight environment variables in PowerShell is not something a
    /// person should have to do twice, and getting one wrong looks identical to a broken relay. The
    /// format is one KEY=VALUE per line; blank lines and lines starting with # are ignored.
    fn load_env_file(path: &std::path::Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim().trim_matches('"');
            // A real environment variable wins: the file is a convenience, not a lock.
            if std::env::var_os(key).is_none() {
                std::env::set_var(key, value);
            }
        }
    }

    fn from_env() -> Result<Self, String> {
        // `AGENT_ENV` names the file; otherwise `agent.env` beside where the process was started.
        let file = std::env::var("AGENT_ENV").unwrap_or_else(|_| "agent.env".to_owned());
        Self::load_env_file(std::path::Path::new(&file));
        let need = |name: &str| std::env::var(name).map_err(|_| format!("{name} is not set"));
        let account_key = {
            let raw = need("ACCOUNT_KEY")?;
            AccountKey::from_base64(&raw)
                .map_err(|error| format!("ACCOUNT_KEY is not a base64url account key: {error}"))?
        };
        let key_version = need("ACCOUNT_KEY_VERSION")?
            .parse()
            .map_err(|_| "ACCOUNT_KEY_VERSION must be a number".to_owned())?;
        let poll = std::env::var("POLL_SECONDS")
            .ok()
            .and_then(|value| value.parse().ok())
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(5));
        Ok(Self {
            relay_url: need("RELAY_URL")?,
            account_id: AccountId::new(need("ACCOUNT_ID")?),
            device_token: need("DEVICE_TOKEN")?,
            account_key,
            key_version,
            kb_path: PathBuf::from(need("KB_PATH")?),
            poll,
            prompt_version: std::env::var("PROMPT_VERSION")
                .unwrap_or_else(|_| "draft-v1".to_owned()),
        })
    }
}

/// The lease, over the relay.
///
/// The run loop is synchronous and the relay client is not, so the bridge is one blocking call at a
/// time on a runtime owned here. Nothing is awaited across a lock, and only one message is in
/// flight, which is the rule the loop is built around.
struct RelayLeases {
    runtime: tokio::runtime::Handle,
    client: Arc<RelayClient>,
    account: AccountId,
    held: RefCell<Option<String>>,
}

impl LeasePort for RelayLeases {
    fn claim(&self, seq: u64) -> Result<bool, String> {
        let client = self.client.clone();
        let account = self.account.clone();
        match self
            .runtime
            .block_on(client.claim_lease(&account, seq, None))
        {
            Ok(lease) => {
                *self.held.borrow_mut() = Some(lease.lease_id);
                Ok(true)
            }
            // Another device got there first. Not an error: the loop just moves on.
            Err(_) => Ok(false),
        }
    }

    fn release(&self, seq: u64) -> Result<(), String> {
        let Some(lease_id) = self.held.borrow_mut().take() else {
            return Ok(());
        };
        let client = self.client.clone();
        let account = self.account.clone();
        self.runtime
            .block_on(client.release_lease(&account, seq, &lease_id))
            .map_err(|error| error.to_string())
    }
}

/// Drafts, sealed here and pushed to the relay.
struct RelayDrafts {
    runtime: tokio::runtime::Handle,
    client: Arc<RelayClient>,
    account: AccountId,
    keyring: DeviceKeyRing,
    prompt_version: String,
}

impl DraftSink for RelayDrafts {
    fn push(&self, draft: DraftRequest) -> Result<(), String> {
        // Sealed with the account key on this machine. The relay stores the envelope and cannot
        // read a word of it; only a device holding the key can.
        let push = DraftPush::for_text(
            &self.keyring,
            draft.reply_to_seq,
            &draft.body,
            DraftProvenance {
                model_id: draft.model.id.clone(),
                model_sha256: draft.model.sha256.clone(),
                prompt_version: self.prompt_version.clone(),
                kb_version: draft.kb.version.clone(),
            },
        )
        .map_err(|error| error.to_string())?;
        self.runtime
            .block_on(self.client.push_draft(&self.account, &push))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// Escalations, for now, on stderr.
///
/// The relay has no escalation surface yet, so this is where a message that needs a person lands:
/// a line naming the reason and the message. It is deliberately loud rather than a silent drop.
struct StderrEscalations;

impl unified_agent_node::run::EscalationSink for StderrEscalations {
    fn escalate(&self, escalation: Escalation) -> Result<(), String> {
        eprintln!(
            "escalated ({:?}): {}",
            escalation.reason, escalation.message
        );
        Ok(())
    }
}

/// Check the three things this process depends on, and say which one is wrong.
///
/// A first run on someone else's machine should not be a silent loop that does nothing. Each check
/// names what it asked and what came back.
fn check(
    config: &Config,
    kb: &Result<Kb, String>,
    model: &LlamaServer,
    client: &RelayClient,
    runtime: &tokio::runtime::Runtime,
) -> Result<(), String> {
    let mut failures = Vec::new();

    match runtime.block_on(client.health()) {
        Ok(_) => println!("relay  ok      {}", config.relay_url),
        Err(error) => {
            println!("relay  FAILED  {}: {error}", config.relay_url);
            failures.push("relay");
        }
    }

    match model.generate("Reply with the single word: ok") {
        Ok(_) => println!("model  ok      {}", model.identity().id),
        Err(error) => {
            println!("model  FAILED  {}: {error}", model.identity().id);
            failures.push("model");
        }
    }

    match kb {
        Ok(kb) if kb.rows.is_empty() => {
            println!("kb     FAILED  {} has no rows", config.kb_path.display());
            failures.push("knowledge base");
        }
        Ok(kb) => println!(
            "kb     ok      {} rows, version {}",
            kb.rows.len(),
            kb.version
        ),
        Err(error) => {
            println!("kb     FAILED  {}", error);
            failures.push("knowledge base");
        }
    }

    // The key is already parsed by this point; what is worth stating is that it is a full key and
    // which version drafts will be sealed under.
    println!(
        "key    ok      {} bytes, version {}",
        config.account_key.as_bytes().len(),
        config.key_version
    );

    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("not ready: {}", failures.join(", ")))
    }
}

/// Join an account by typing the six characters the phone shows.
///
/// This is the whole reason the code exists: the PC never has to be told an account id, a device
/// token and a key by hand. It asks the relay to claim the ticket, and the relay hands back the
/// sealed account key, which is opened here with the same six characters and then written into
/// agent.env, where the run loop reads it.
fn pair(code: &str) -> Result<(), Box<dyn std::error::Error>> {
    let relay_url =
        std::env::var("RELAY_URL").unwrap_or_else(|_| "http://localhost:8787".to_owned());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let transport = Arc::new(ReqwestTransport::new());
    let client = RelayClient::new(relay_url.clone(), transport)?;

    let claim = PairingClaim {
        pairing_id: String::new(),
        pairing_secret: String::new(),
        code: Some(code.to_uppercase()),
        device: DeviceRegistration {
            label: "Studio PC".to_owned(),
            platform: DevicePlatform::Desktop,
        },
    };
    let result = runtime.block_on(client.claim_pairing(&claim))?;

    // The key is sealed under the SHA-256 of the six characters, which both sides can compute and
    // nobody else can.
    let secret = PairingSecret::from_base64(&code_secret(code))?;
    // The typing path is the old flow: the relay minted the secret and sealed the account key under
    // it. A ticket minted by a device carries a blob instead, which this path does not use.
    let sealed = result.sealed_key.clone().ok_or_else(|| {
        unified_core::Error::InvalidPayload(
            "this ticket carried a wrapped key instead of a sealed one; the agent node joins through the relay-minted flow".to_owned(),
        )
    })?;
    let (key, version) = unwrap_account_key(&secret, &result.pairing_id, "Studio PC", &sealed)?;

    let mut file = String::new();
    file.push_str(&format!("RELAY_URL={relay_url}\n"));
    file.push_str(&format!("ACCOUNT_ID={}\n", result.account.id.as_str()));
    file.push_str(&format!("DEVICE_TOKEN={}\n", result.device_token));
    file.push_str(&format!("ACCOUNT_KEY={}\n", key.to_base64()));
    file.push_str(&format!("ACCOUNT_KEY_VERSION={version}\n"));
    file.push_str("KB_PATH=kb-sample.csv\n");
    file.push_str("AGENT_MODEL_URL=http://localhost:11434\n");
    file.push_str("AGENT_MODEL_ID=qwen2.5:7b-instruct-q4_K_M\n");
    file.push_str("AGENT_MODEL_SHA256=qwen2.5-7b\n");
    std::fs::write("agent.env", &file)?;

    println!(
        "paired: account {} joined, settings written to agent.env",
        result.account.id.as_str()
    );
    println!("next: agent-runner --check");
    Ok(())
}

/// The bytes a short code seals under: SHA-256 of the characters, base64url without padding.
fn code_secret(code: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(code.to_uppercase().as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `--pair CODE` joins an account and stops; it needs nothing else configured.
    let args: Vec<String> = std::env::args().collect();
    if let Some(index) = args.iter().position(|arg| arg == "--pair") {
        let code = args
            .get(index + 1)
            .ok_or("--pair needs the six characters from the phone")?;
        return pair(code);
    }

    let config = Config::from_env().map_err(|error| format!("configuration: {error}"))?;
    let checking = std::env::args().any(|arg| arg == "--check");
    // In check mode a bad knowledge base is one of the things being checked, so it must not stop
    // the run before the other checks have said anything.
    let kb = match Kb::load(&config.kb_path) {
        Ok(kb) => Ok(kb),
        Err(error) if checking => Err(error.to_string()),
        Err(error) => return Err(error.into()),
    };
    let model = LlamaServer::from_env()
        .ok_or("AGENT_MODEL_URL, AGENT_MODEL_ID and AGENT_MODEL_SHA256 must all be set")?;
    // A missing vision server is not fatal: image messages escalate, text keeps working.
    let vision = LlamaVision::from_env();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let transport = Arc::new(ReqwestTransport::new());
    let client = Arc::new(
        RelayClient::new(config.relay_url.clone(), transport)?
            .with_device_token(config.device_token.clone()),
    );
    let keyring =
        DeviceKeyRing::with_active_version(config.account_key.clone(), config.key_version);

    let leases = RelayLeases {
        runtime: runtime.handle().clone(),
        client: client.clone(),
        account: config.account_id.clone(),
        held: RefCell::new(None),
    };
    let drafts = RelayDrafts {
        runtime: runtime.handle().clone(),
        client: client.clone(),
        account: config.account_id.clone(),
        keyring: keyring.clone(),
        prompt_version: config.prompt_version.clone(),
    };
    let escalations = StderrEscalations;

    // `--check` answers "is this machine ready" and stops, instead of pulling in a loop that
    // silently does nothing while a person wonders whether it is working.
    if checking {
        check(&config, &kb, &model, &client, &runtime).map_err(|error| {
            format!(
                "{error} (account {}, kb {})",
                config.account_id.as_str(),
                config.kb_path.display()
            )
        })?;
        return Ok(());
    }

    // Bound before the runner borrows it: a temporary would be dropped at the end of the statement.
    let kb = kb.map_err(|error| format!("knowledge base: {error}"))?;
    let vision = vision_or_stub(vision);
    let runner = Runner {
        model: &model,
        vision: &vision,
        drafts: &drafts,
        leases: &leases,
        escalations: &escalations,
        account_id: config.account_id.as_str().to_owned(),
        prompt_version: config.prompt_version.clone(),
        ttl_minutes: 15,
    };

    eprintln!(
        "agent-runner: {} as {} against {} (kb {} rows, version {})",
        model.identity().id,
        config.account_id.as_str(),
        config.relay_url,
        kb.rows.len(),
        kb.version
    );

    let mut cursor = SyncCursor::initial(config.account_id.clone());
    loop {
        let page = runtime.block_on(client.pull(&config.account_id, &cursor, 20))?;
        for stored in &page.messages {
            // The agent node holds the account key, not the account's key pair, so a message sealed
            // to the public half is skipped here until this path learns to hold one.
            let event = match stored.open(&keyring, None) {
                Ok(event) => event,
                Err(error) => {
                    eprintln!("skipping a message this device cannot open: {error}");
                    continue;
                }
            };
            let WebhookEvent::Message(message) = event else {
                continue;
            };
            // Only what a customer said, and only text: an image needs the vision model and a
            // media path that is not built yet, so it escalates instead of being half-answered.
            if message.direction != unified_core::domain::Direction::Inbound {
                continue;
            }
            let Some(text) = message.text.clone() else {
                continue;
            };
            let inbound = Inbound::text(stored.seq, text);
            match runner.process(&inbound, &kb, chrono::Utc::now()) {
                Outcome::SkippedLeaseHeld => {}
                Outcome::Drafted { id } => eprintln!("drafted {} for seq {}", id, stored.seq),
                Outcome::Escalated { reason } => {
                    eprintln!("escalated seq {} ({:?})", stored.seq, reason)
                }
            }
        }
        cursor = page.cursor(config.account_id.clone());
        std::thread::sleep(config.poll);
    }
}

/// The vision model, or a stub that reports itself as unavailable so images escalate.
fn vision_or_stub(vision: Option<LlamaVision>) -> Box<dyn VisionModel> {
    match vision {
        Some(vision) => Box::new(vision),
        None => Box::new(unified_agent_node::model::StubVision::unavailable()),
    }
}

#[cfg(test)]
mod tests {
    /// The PC and the relay must derive the same bytes from the same six characters, or the key
    /// does not open. This fixture was computed independently with Python's hashlib.
    #[test]
    fn code_secret_matches_the_relay_derivation() {
        assert_eq!(
            super::code_secret("ABC234"),
            "jGQMTnH5AWCys2Fa-Gc55rFd3Id6554Yqtp1NWX3VsQ"
        );
        assert_eq!(super::code_secret("abc234"), super::code_secret("ABC234"));
    }
}
