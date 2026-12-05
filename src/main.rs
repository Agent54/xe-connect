use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use clap::{Parser, Subcommand};
use futures_util::FutureExt;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, header::HOST};
use hyper_util::{
    client::legacy::Client,
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use iroh::EndpointAddr;
use tokio::{net::TcpListener, time::timeout};
use xe_connect::{
    Agent, Config, Peer, StateStore,
    config::{Listen, Settings, Ticket, Upstream},
};

#[derive(Parser)]
#[command(
    version,
    about = "Noninteractive HTTP bridge between paired iroh computers"
)]
struct Args {
    /// Persistent identity and configuration directory; defaults to the working directory.
    #[arg(long, alias = "folder", global = true, default_value = ".")]
    state_dir: PathBuf,
    /// Persist the local listener: a loopback address, or unix:/absolute/path.
    #[arg(long, global = true)]
    listen: Option<Listen>,
    /// Persist the local service gateway: a loopback HTTP(S) origin, or
    /// unix:/absolute/path. Requested <name>.app.localhost hosts are preserved.
    #[arg(long, global = true)]
    upstream: Option<String>,
    /// Persist the HEAD / probe deadline in milliseconds (default: 500).
    #[arg(long, global = true)]
    probe_timeout_ms: Option<u64>,
    #[arg(long, global = true)]
    device_name: Option<String>,
    #[arg(long, global = true)]
    user_name: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the agent (also the default when no command is supplied).
    Serve {
        /// Preview mode: bind the unix: upstream and answer paired computers with
        /// this device's name and the requested service, never real applications.
        #[arg(long)]
        echo_upstream: bool,
    },
    /// Print a one-use pairing ticket, valid for 10 minutes by default.
    Invite {
        #[arg(long, default_value_t = 600)]
        expires_in: u64,
    },
    /// Redeem a ticket and persist the connection on both computers.
    Pair { ticket: String },
    /// Print the saved peers and cached hostname routes as JSON.
    Peers,
    /// Remove a peer, its cached routes, and active connections.
    Unpair { endpoint_id: String },
    /// Print this computer's persistent endpoint ID.
    Id,
    /// Print a private authenticated link to the running agent's diagnostics UI.
    Ui,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let settings = Settings {
        listen: args.listen,
        upstream: args.upstream,
        probe_timeout_ms: args.probe_timeout_ms,
        device_name: args.device_name,
        user_name: args.user_name,
    };
    let initial_settings = settings.clone();
    let (store, identity, running) = disk(move || {
        let store = StateStore::open(args.state_dir)?;
        let identity = store.identity()?;
        let running = store.agent_running()?;
        if !running {
            store.update::<Config, _>(|config| {
                if config.profile.device_name.is_empty() {
                    config.profile.device_name =
                        format!("computer-{}", &identity.public().to_string()[..8]);
                }
                initial_settings.apply(config)
            })?;
        }
        Ok((store, identity, running))
    })
    .await?;
    let id = identity.public().to_string();
    if running && !settings.is_empty() {
        control(
            &store,
            Method::POST,
            "/_xe/config",
            Some(serde_json::to_vec(&settings)?),
        )
        .await?;
    }

    match args.command.unwrap_or(Command::Serve {
        echo_upstream: false,
    }) {
        Command::Serve { echo_upstream } => {
            let reader = store.clone();
            let config = disk(move || reader.read::<Config>()).await?;
            let upstream = config.upstream()?;
            ensure!(
                !echo_upstream || matches!(upstream, Upstream::Unix(_)),
                "--echo-upstream requires --upstream unix:/path"
            );
            // TCP binds first so a busy port fails before identity work. A Unix
            // socket may replace a stale file, so it waits for the agent lock.
            let tcp = match &config.listen {
                Listen::Tcp(address) => Some(
                    TcpListener::bind(address)
                        .await
                        .context("bind HTTP listener")?,
                ),
                Listen::Unix(_) => None,
            };
            let agent = Agent::start(store.clone()).await?;
            let mut sockets = Vec::new();
            let result = serve(
                &agent,
                &config,
                tcp,
                echo_upstream.then_some(upstream),
                &mut sockets,
                &id,
                &store,
            )
            .await;
            agent.close().await;
            for path in sockets {
                let _ = std::fs::remove_file(path);
            }
            result?;
        }
        Command::Invite { expires_in } => {
            let ticket: Ticket = if running {
                serde_json::from_slice(
                    &control(
                        &store,
                        Method::POST,
                        "/_xe/invite",
                        Some(serde_json::to_vec(&expires_in)?),
                    )
                    .await?,
                )?
            } else {
                disk(move || {
                    let config = store.read::<Config>()?;
                    let peer = Peer {
                        address: config
                            .last_address
                            .unwrap_or_else(|| EndpointAddr::new(identity.public())),
                        profile: config.profile,
                    }
                    .sanitized();
                    xe_connect::agent::create_invitation(
                        &store,
                        peer,
                        Duration::from_secs(expires_in),
                    )
                })
                .await?
            };
            println!("{}", ticket.encode()?);
        }
        Command::Pair { ticket } => {
            let parsed = Ticket::decode(&ticket)?;
            let peer = if running {
                serde_json::from_slice::<Peer>(
                    &control(
                        &store,
                        Method::POST,
                        "/_xe/pair",
                        Some(serde_json::to_vec(&ticket)?),
                    )
                    .await?,
                )?
            } else {
                let agent = Agent::start(store).await?;
                let result = agent.pair(parsed).await;
                agent.close().await;
                result?
            };
            println!("{}", serde_json::to_string(&peer)?);
        }
        Command::Peers => {
            let config = disk(move || store.read::<Config>()).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({ "peers": config.peers, "routes": config.routes })
                )?
            );
        }
        Command::Unpair { endpoint_id } => {
            let id = endpoint_id.parse::<iroh::PublicKey>()?.to_string();
            if running {
                control(
                    &store,
                    Method::POST,
                    "/_xe/unpair",
                    Some(serde_json::to_vec(&id)?),
                )
                .await?;
            } else {
                let removed = id.clone();
                disk(move || {
                    store.update::<Config, _>(|config| {
                        config.remove_peer(&removed);
                        Ok(())
                    })
                })
                .await?;
            }
            println!("{}", serde_json::json!({ "removed": id }));
        }
        Command::Id => println!("{id}"),
        Command::Ui => {
            ensure!(
                cfg!(feature = "web-ui"),
                "this binary was built without the web-ui feature"
            );
            ensure!(running, "start the agent before opening its UI");
            let config = disk(move || store.read::<Config>()).await?;
            match config.listen {
                Listen::Tcp(address) => {
                    println!("http://{address}/_xe/ui/#token={}", config.control_token)
                }
                Listen::Unix(path) => {
                    eprintln!(
                        "The agent listens on unix:{}; open /_xe/ui/ through a same-origin gateway (Xe Launcher: compose-ui.localhost/_xe/ui/).",
                        path.display()
                    );
                    println!("/_xe/ui/#token={}", config.control_token);
                }
            }
        }
    }
    Ok(())
}

async fn serve(
    agent: &std::sync::Arc<Agent>,
    config: &Config,
    tcp: Option<TcpListener>,
    echo: Option<Upstream>,
    sockets: &mut Vec<PathBuf>,
    id: &str,
    store: &StateStore,
) -> Result<()> {
    let serving = match (&config.listen, tcp) {
        (Listen::Tcp(_), Some(listener)) => agent.clone().serve_http(listener).boxed(),
        #[cfg(unix)]
        (Listen::Unix(path), _) => {
            let listener = xe_connect::agent::bind_unix_socket(path)?;
            sockets.push(path.clone());
            agent.clone().serve_unix(listener).boxed()
        }
        _ => bail!("unsupported listener {}", config.listen),
    };
    let echo_upstream = echo.is_some();
    let echoing = match echo {
        #[cfg(unix)]
        Some(Upstream::Unix(path)) => {
            let listener = xe_connect::agent::bind_unix_socket(&path)?;
            sockets.push(path);
            agent.clone().serve_echo(listener).boxed()
        }
        Some(_) => bail!("--echo-upstream requires --upstream unix:/path"),
        None => futures_util::future::pending().boxed(),
    };
    println!(
        "{}",
        serde_json::json!({
            "event": "ready", "endpoint_id": id, "listen": config.listen,
            "upstream": config.upstream, "echo_upstream": echo_upstream,
            "state_dir": store.directory(), "device_name": config.profile.device_name,
            "user_name": config.profile.user_name,
        })
    );
    tokio::select! {
        result = serving => result,
        result = echoing => result,
        result = shutdown_signal() => result,
    }
}

async fn disk<R: Send + 'static>(work: impl FnOnce() -> Result<R> + Send + 'static) -> Result<R> {
    tokio::task::spawn_blocking(work).await?
}

async fn control(
    store: &StateStore,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    let reader = store.clone();
    let config = disk(move || reader.read::<Config>()).await?;
    let request = Request::builder()
        .method(method)
        .header("authorization", format!("Bearer {}", config.control_token))
        .header("content-type", "application/json");
    let request = match &config.listen {
        Listen::Tcp(address) => request.uri(format!("http://{address}{path}")),
        Listen::Unix(_) => request.uri(path).header(HOST, "localhost"),
    }
    .body(Full::new(Bytes::from(body.unwrap_or_default())))?;
    timeout(Duration::from_secs(30), async {
        let response = match &config.listen {
            Listen::Tcp(_) => {
                Client::builder(TokioExecutor::new())
                    .pool_timer(TokioTimer::new())
                    .build_http()
                    .request(request)
                    .await?
            }
            #[cfg(unix)]
            Listen::Unix(socket) => {
                let stream = tokio::net::UnixStream::connect(socket)
                    .await
                    .with_context(|| format!("connect to agent at unix:{}", socket.display()))?;
                let (mut sender, connection) =
                    hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
                tokio::spawn(connection);
                sender.send_request(request).await?
            }
            #[cfg(not(unix))]
            Listen::Unix(_) => bail!("Unix socket listeners are not supported on this platform"),
        };
        let status = response.status();
        let bytes = Limited::new(response.into_body(), 32_768)
            .collect()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .to_bytes()
            .to_vec();
        ensure!(
            status.is_success(),
            "agent rejected command: {}",
            String::from_utf8_lossy(&bytes)
        );
        Ok::<_, anyhow::Error>(bytes)
    })
    .await?
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = terminate.recv() => {},
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
