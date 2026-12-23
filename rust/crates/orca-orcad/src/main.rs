//! Headless Orca daemon: `orcad serve`.

mod binary_terminal;
mod dispatch;
mod lock;
mod mobile;
mod provider;
mod ready;

use clap::{Parser, Subcommand};
use orca_mobile::store::PairingStore;
use orca_os::log::{self, HostKind, LogConfig};
use orca_rpc::Server;
use std::{io::Write, path::PathBuf, process::ExitCode, sync::Arc};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const EXIT_CONFIGURATION: u8 = 78;
const EXIT_FAILED: u8 = 1;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Parser)]
#[command(name = "orcad", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Preflight,
    Serve(ServeArgs),
}

#[derive(clap::Args)]
struct ServeArgs {
    /// Data root. Defaults to $ORCA_USER_DATA, then ~/.orca.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// WebSocket port on loopback (defaults to 6768, falling back on conflict); 0 picks a free one.
    #[arg(long, default_value_t = orca_rpc::DEFAULT_WS_PORT)]
    port: u16,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    no_pairing: bool,
    #[arg(long)]
    desktop: bool,
    #[cfg(all(unix, any(debug_assertions, feature = "chat-fixture")))]
    #[arg(long,hide=true,value_parser=clap::value_parser!(u8).range(0..=5))]
    fixture_chats: Option<u8>,
}

fn data_root(arg: Option<PathBuf>) -> Option<PathBuf> {
    arg.or_else(|| std::env::var_os("ORCA_USER_DATA").map(PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".orca"))
        })
}

/// Opens existing profile DBs only; a schema-less new file would confuse the Electron build.
async fn open_profile_state(root: &std::path::Path) -> Option<orca_state::ProfileStateStore> {
    match orca_state::ProfileStateStore::open_profile(root, "default").await {
        Ok(state) => Some(state),
        Err(e) => {
            tracing::warn!("profile-state.db unavailable: {e}");
            None
        }
    }
}

fn ws_endpoint(dir: &std::path::Path) -> Option<String> {
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("orca-runtime.json")).ok()?).ok()?;
    meta["transports"]
        .as_array()?
        .iter()
        .find(|t| t["kind"] == "websocket")
        .and_then(|t| t["endpoint"].as_str().map(str::to_owned))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve(args: ServeArgs) -> Result<(), (u8, String)> {
    let config = |e: &dyn std::fmt::Display| (EXIT_CONFIGURATION, e.to_string());
    let root = data_root(args.data_dir).ok_or_else(|| config(&"no data directory available"))?;
    orca_os::startup::writable(&root).map_err(|e| config(&e))?;
    let _lock = lock::acquire(&root, VERSION).map_err(|e| config(&e))?;
    let _log = log::init(LogConfig::new(root.join("logs"), HostKind::Local))
        .map_err(|e| (EXIT_FAILED, e.to_string()))?;
    orca_os::startup::check_os(false).map_err(|e| config(&e))?;
    let (state, profile) = if args.desktop {
        let profile = orca_methods::Profile::desktop(root.clone()).await;
        (profile.store().cloned(), Some(profile))
    } else {
        (open_profile_state(&root).await, None)
    };

    let runtime_id = uuid::Uuid::new_v4().to_string();
    let keys = Arc::new(mobile::load_or_create_keys(&root).map_err(|e| config(&e))?);
    let store = Arc::new(
        PairingStore::open(root.join(orca_mobile::store::DEVICE_REGISTRY_FILENAME))
            .map_err(|e| config(&e))?,
    );
    let dispatcher = dispatch::Orcad::new(runtime_id.clone(), VERSION, state, profile)
        .await
        .with_pairing(store.clone())
        .with_shell_wrappers(root.join("shell-wrappers"));
    let sessions = dispatcher.sessions.clone();
    let chats = dispatcher.chats.clone();
    #[cfg(all(unix, any(debug_assertions, feature = "chat-fixture")))]
    if let Some(count) = args.fixture_chats {
        let home = std::env::var_os("HOME").ok_or_else(|| config(&"Missing fixture home"))?;
        if std::env::var_os("PATH").as_ref() != Some(&home)
            || std::env::var_os("ORCA_SKIP_LOGIN_SHELL_PATH").is_none()
            || std::fs::read(PathBuf::from(&home).join("claude"))
                .ok()
                .as_deref()
                != Some(include_bytes!("../tests/fake_claude.py").as_slice())
        {
            return Err(config(&"Fixture requires an isolated synthetic CLI"));
        }
        for _ in 0..count {
            let launch = orca_agents::claude::Launch::new(home.clone().into());
            chats.start(launch).await.map_err(|e| config(&e))?;
        }
    }
    let server = Server::start_with_mobile(
        &root,
        runtime_id.clone(),
        Some(args.port),
        dispatcher,
        Arc::new(mobile::Registry(store.clone())),
        Some(keys.clone()),
    )
    .await
    .map_err(|e| (EXIT_FAILED, format!("Cannot start the RPC server: {e}")))?;

    let bound = ws_endpoint(&root);
    let pairing = match (&bound, args.no_pairing) {
        (Some(endpoint), false) => match mobile::mint_offer(&store, &keys, endpoint) {
            Ok(offer) => ready::Pairing::Offer {
                url: offer.url,
                endpoint: endpoint.clone(),
                device_id: offer.device_id,
            },
            Err(e) => {
                tracing::warn!("pairing offer unavailable: {e}");
                ready::Pairing::Unavailable
            }
        },
        (_, true) => ready::Pairing::Disabled,
        _ => ready::Pairing::Unavailable,
    };
    let readiness = ready::Readiness {
        runtime_id,
        advertised: bound.clone(),
        bound,
        pairing,
    };
    // Stdout is the readiness API: nothing else may be written there.
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", ready::render(&readiness, args.json))
        .and_then(|()| out.flush())
        .map_err(|e| (EXIT_FAILED, e.to_string()))?;
    drop(out);
    shutdown_signal().await;
    drop(server);
    let ((), result) = tokio::join!(sessions.shutdown(), chats.shutdown());
    result.map_err(|e| (EXIT_FAILED, e.to_string()))?;
    Ok(())
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--claude-provider")) {
        return ExitCode::from(provider::run());
    }
    run()
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn run() -> ExitCode {
    let cli = Cli::parse();
    if matches!(cli.command, Some(Command::Preflight)) {
        let Ok(host) = orca_health::Host::local() else {
            return ExitCode::FAILURE;
        };
        println!("{}", host.snapshot());
        return ExitCode::SUCCESS;
    }
    let Some(Command::Serve(args)) = cli.command else {
        println!("orcad {VERSION}");
        return ExitCode::SUCCESS;
    };
    match serve(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}
