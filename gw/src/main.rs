use clap::builder::PossibleValuesParser;
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

const HELP_TEMPLATE: &str = "\
{about-with-newline}
{usage-heading} {usage}

{all-args}{after-help}";

const EXAMPLES: &str = "\
Examples:
  gw serve                      run the gateway
  gw login anthropic work       log in and name the account \"work\"
  gw setup                      connect the coding tools found on this machine
  gw models --refresh           update model lists from the providers
  gw status                     show agents, accounts and usage
  gw account list               show stored accounts";

#[derive(Parser)]
#[command(
    name = "gw",
    version,
    about = "One local gateway for all your LLM agents.",
    styles = gw::ui::styles(),
    help_template = HELP_TEMPLATE,
    after_help = EXAMPLES
)]
struct Cli {
    /// Config file (default: $GW_CONFIG or ~/.config/gw/config.toml)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Administer the system gateway as llm-gateway through sudo (Linux).
    #[arg(long, global = true, conflicts_with = "config")]
    service: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum ComboCmd {
    /// Show every combo and the order its targets are tried
    List,
    /// Create a combo, or replace an existing one's strategy and targets
    Set {
        name: String,
        #[arg(value_parser = PossibleValuesParser::new(gw::combo::Strategy::ALL.map(|s| s.name())))]
        strategy: String,
        /// Targets in the order to try, as provider/model (add *N to weight round_robin)
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Delete a combo
    Rm { name: String },
}

#[derive(Subcommand)]
enum McpCmd {
    /// Show the MCP servers gw runs, who may use them, and cached tool counts
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add a stdio MCP server: `gw mcp add web --agents pi -- npx -y some-mcp`
    Add {
        name: String,
        /// Agents allowed to use it, comma separated, or `*`; none means nobody yet
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        /// Environment variable to forward from gw (repeat); the value is never stored
        #[arg(long = "env")]
        env: Vec<String>,
        /// Run one process per agent session (servers that keep state, like a browser)
        #[arg(long)]
        per_session: bool,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Remove a server
    Rm { name: String },
    /// Turn a server back on
    Enable { name: String },
    /// Hide a server from every agent, keeping its settings
    Disable { name: String },
    /// Let an agent use servers
    Allow {
        agent: String,
        #[arg(required = true)]
        servers: Vec<String>,
    },
    /// Stop an agent from using servers
    Deny {
        agent: String,
        #[arg(required = true)]
        servers: Vec<String>,
    },
    /// Manage the per-agent tokens agents use to reach /mcp
    #[command(subcommand)]
    Token(TokenCmd),
    /// Start a server, list its tools, report the startup time, then stop it
    Test { name: String },
    /// Forget cached tool lists (one server, or all)
    Refresh { name: Option<String> },
}

#[derive(Subcommand)]
enum TokenCmd {
    /// Create (or replace) an agent's token and print it once
    Add { agent: String },
    /// Replace an agent's token; the old one stops working
    Rotate { agent: String },
    /// Delete an agent's token
    Rm { agent: String },
    /// Agents that have a token
    List,
}

#[derive(Subcommand)]
enum Cmd {
    /// Manage local official Antigravity CLI profiles (independent of model routing)
    #[command(name = "agy-cli", alias = "agy", subcommand, hide = true)]
    Agy(gw::agy::Command),
    /// Manage isolated official Kiro CLI profiles and ACP sessions
    #[command(name = "kiro-cli", subcommand, hide = true)]
    KiroCli(gw::agy::Command),
    /// Restart the systemd user service
    Restart,
    /// Run the gateway
    Serve {
        /// File holding the gateway key (overrides `api_key_file` in config; or set `GW_API_KEY_FILE`)
        #[arg(long)]
        api_key_file: Option<PathBuf>,
    },
    /// Point an agent's config at this gateway
    Connect {
        #[arg(value_parser = PossibleValuesParser::new(gw::connect::AGENTS))]
        agent: String,
        /// Base URL to write (default: http://<listen>/v1)
        #[arg(long)]
        url: Option<String>,
        /// File holding the gateway key
        #[arg(long)]
        key_file: Option<PathBuf>,
        /// Show what would change without writing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Restore the values `gw connect` replaced
    Disconnect {
        #[arg(value_parser = PossibleValuesParser::new(gw::connect::AGENTS))]
        agent: String,
    },
    /// Find installed coding tools and point the ones you choose at this gateway
    Setup {
        /// Connect every detected tool without asking
        #[arg(long, short)]
        yes: bool,
        /// Show what would change without writing anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Show connected agents, accounts, quota and recent usage
    Status {
        /// Window of usage to summarise, e.g. 24h, 7d, 30m
        #[arg(long, default_value = "7d")]
        since: String,
        /// Fetch quota and prices again instead of showing the last saved figures
        #[arg(long)]
        refresh: bool,
        /// Show each account's login email
        #[arg(long)]
        emails: bool,
        /// Print usage and quota as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show, create, change or delete combos (named fallback chains of provider models)
    #[command(subcommand)]
    Combo(ComboCmd),
    /// Share MCP servers with agents through gw's /mcp endpoint
    #[command(subcommand)]
    Mcp(McpCmd),
    /// List the models the running gateway serves
    Models {
        /// Ask the providers for their live model lists first
        #[arg(long)]
        refresh: bool,
        /// Refresh only this provider (requires --refresh).
        #[arg(long, requires = "refresh")]
        provider: Option<String>,
        /// Show which account can use which model (discovered providers only)
        #[arg(long, conflicts_with = "json")]
        accounts: bool,
        /// Also list provider@account/model for providers with several accounts
        #[arg(long, conflicts_with = "accounts")]
        pinned: bool,
        /// Print JSON
        #[arg(long)]
        json: bool,
        /// Only models whose id contains this text
        filter: Option<String>,
    },
    /// Log in to a provider and store the account
    Login {
        #[arg(
            value_parser = PossibleValuesParser::new(gw::providers::NAMES),
            required_unless_present = "expired"
        )]
        provider: Option<String>,
        /// Account label (default: the provider name)
        label: Option<String>,
        /// Force the device-code flow (openai only)
        #[arg(long)]
        device: bool,
        /// Print the URL instead of opening a browser
        #[arg(long)]
        no_browser: bool,
        /// Store an API key instead of signing in (anthropic, openai-api, command-code, gemini-api, opencode)
        #[arg(
            long,
            value_name = "KEY",
            num_args = 0..=1,
            require_equals = true,
            conflicts_with = "device"
        )]
        key: Option<Option<String>>,
        /// Like --key, reading the key from this environment variable
        #[arg(long, value_name = "VAR", conflicts_with_all = ["device", "key"])]
        env: Option<String>,
        /// Print JSON
        #[arg(long)]
        json: bool,
        /// Log in again to every account that needs it, one after another
        #[arg(long, conflicts_with_all = ["provider", "label", "device", "json", "key", "env"])]
        expired: bool,
    },
    /// Manage stored accounts
    Account {
        #[command(subcommand)]
        cmd: AccountCmd,
    },
}

#[derive(Subcommand)]
enum AccountCmd {
    /// List stored accounts
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Recheck an account the provider disabled, on the next request
    Recheck {
        #[arg(value_parser = PossibleValuesParser::new(gw::providers::NAMES))]
        provider: String,
        /// Account id or label, as shown by `gw account list`
        id: String,
    },
    /// Rename one stored account (restart a running gateway to apply the new label there)
    Rename {
        #[arg(value_parser = PossibleValuesParser::new(gw::providers::NAMES))]
        provider: String,
        /// Account id or current label, as shown by `gw account list`
        id: String,
        label: String,
    },
    /// Remove one stored account
    Remove {
        #[arg(value_parser = PossibleValuesParser::new(gw::providers::NAMES))]
        provider: String,
        /// Account id, as shown by `gw account list`
        id: String,
        /// Print JSON and skip the confirmation prompt
        #[arg(long)]
        json: bool,
    },
}

fn service_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut positional = false;
    args.into_iter()
        .filter(|arg| {
            if arg == "--" {
                positional = true;
            }
            positional || arg != "--service"
        })
        .collect()
}

fn service_command(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Login { .. }
            | Cmd::Account { .. }
            | Cmd::Status { .. }
            | Cmd::Models { .. }
            | Cmd::Combo(ComboCmd::List)
            | Cmd::Mcp(
                McpCmd::List { .. }
                    | McpCmd::Token(_)
                    | McpCmd::Test { .. }
                    | McpCmd::Refresh { .. }
            )
    )
}

fn service_admin(cli: &Cli) -> anyhow::Result<std::process::ExitStatus> {
    anyhow::ensure!(cfg!(target_os = "linux"), "--service requires Linux");
    anyhow::ensure!(
        service_command(&cli.cmd),
        "--service supports login, account, status, models, combo list, and MCP list/token/test/refresh; edit declarative combo/MCP settings in Nix; client setup/connect and serve remain user-local"
    );
    anyhow::ensure!(
        std::path::Path::new("/etc/gw/config.toml").exists(),
        "system gateway config is missing: /etc/gw/config.toml"
    );
    anyhow::ensure!(
        !matches!(&cli.cmd, Cmd::Login { env: Some(_), .. }),
        "--service login does not support --env; use --key for a private prompt"
    );
    let args = service_args(std::env::args_os().skip(1));
    Ok(std::process::Command::new("sudo")
        .args(["-H", "-u", "llm-gateway", "--"])
        .arg(std::env::current_exe()?)
        .args(["--config", "/etc/gw/config.toml"])
        .args(args)
        .status()?)
}

fn main() -> anyhow::Result<()> {
    // Die quietly when stdout closes early (`gw status | head`) instead of panicking in println!.
    // SAFETY: restoring the default disposition of a signal is async-signal-safe and runs
    // before any thread starts.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let cli = Cli::parse();
    if !cli.service
        && cli.config.is_none()
        && std::env::var_os("GW_CONFIG").is_none()
        && std::path::Path::new("/etc/gw/config.toml").exists()
        && service_command(&cli.cmd)
    {
        eprintln!("gw: using personal state, not the system gateway; use `gw --service ...` to administer the service");
    }
    if cli.service {
        let status = service_admin(&cli)?;
        std::process::exit(status.code().unwrap_or(1));
    }
    if let Cmd::Agy(command) = cli.cmd {
        return gw::agy::run(command, &gw::connect::home()?);
    }
    if let Cmd::KiroCli(command) = cli.cmd {
        return gw::kiro_cli::run(command, &gw::connect::home()?);
    }
    // Two workers are enough for a proxy and keep per-thread memory low. Override with GW_THREADS.
    let threads = std::env::var("GW_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()?
        .block_on(run(cli))
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cfg = gw::config::Config::load(cli.config.as_deref())?;
    match cli.cmd {
        Cmd::Agy(_) | Cmd::KiroCli(_) => {
            unreachable!("local AGY commands are dispatched before runtime startup")
        }
        Cmd::Restart => {
            gw::service::systemctl(&["restart", gw::service::NAME])?;
            gw::ui::ok("restarted gw.service");
            Ok(())
        }
        Cmd::Serve { api_key_file } => {
            let mut cfg = cfg;
            if let Some(path) =
                api_key_file.or_else(|| std::env::var_os("GW_API_KEY_FILE").map(PathBuf::from))
            {
                cfg.api_key_file = Some(path);
            }
            gw::server::run(cfg).await
        }
        Cmd::Connect {
            agent,
            url,
            key_file,
            dry_run,
        } => {
            let key_file = key_file.or_else(|| cfg.api_key_file.clone());
            let opts = gw::connect::Connect {
                url: url.unwrap_or_else(|| gw::connect::default_url(cfg.listen)),
                key: read_key(key_file.as_deref())?,
                dry_run,
                models: model_ids(&cfg).await.unwrap_or_default(),
                state_dir: cfg.state_dir,
            };
            report(gw::connect::connect(&agent, &opts, &gw::connect::home()?)?);
            Ok(())
        }
        Cmd::Disconnect { agent } => {
            report(gw::connect::disconnect(
                &agent,
                &gw::connect::home()?,
                &cfg.state_dir,
            )?);
            Ok(())
        }
        Cmd::Status {
            since,
            refresh,
            emails,
            json,
        } => status(&cfg, &since, refresh, emails, json).await,
        Cmd::Combo(cmd) => combo_cmd(&cfg, cli.config.as_deref(), cmd).await,
        Cmd::Mcp(cmd) => mcp_cmd(&cfg, cli.config.as_deref(), cmd).await,
        Cmd::Models {
            refresh,
            provider,
            accounts,
            pinned,
            json,
            filter,
        } => {
            if refresh {
                refresh_models(&cfg, provider.as_deref()).await?;
            }
            if accounts {
                return account_models(&cfg);
            }
            models(&cfg, json, pinned, filter.as_deref()).await
        }
        Cmd::Setup { yes, dry_run } => {
            let config = cli
                .config
                .or_else(|| std::env::var_os("GW_CONFIG").map(PathBuf::from))
                .map(std::path::absolute)
                .transpose()?;
            setup(cfg, config.as_deref(), yes, dry_run).await
        }
        Cmd::Login {
            provider,
            label,
            device,
            no_browser,
            key,
            env,
            json,
            expired,
        } => {
            if expired {
                return gw::login::cli::relogin(no_browser, cfg.state_dir).await;
            }
            let provider = provider.expect("clap requires a provider without --expired");
            let args = gw::login::cli::Login {
                provider,
                device,
                no_browser,
                label,
                json,
                key: match (key, env) {
                    (_, Some(var)) => Some(gw::login::cli::KeySource::Env(var)),
                    (Some(Some(key)), None) => Some(gw::login::cli::KeySource::Value(key)),
                    (Some(None), None) => Some(gw::login::cli::KeySource::Prompt),
                    (None, None) => None,
                },
            };
            gw::login::cli::login(args, cfg.state_dir).await
        }
        Cmd::Account { cmd } => match cmd {
            AccountCmd::List { json } => gw::login::cli::list(json, cfg.state_dir),
            AccountCmd::Recheck { provider, id } => {
                let store = gw::creds::Store::load(&cfg.state_dir)?;
                anyhow::ensure!(
                    store.set_disabled_until(&provider, &id, None),
                    "no {provider} account {id}"
                );
                store.save()?;
                if let Ok(db) = gw::store::Store::open(&cfg.state_dir) {
                    db.clear_holds(&provider, &id)?;
                }
                gw::ui::ok(&format!("{provider}/{id}: the next request rechecks it"));
                Ok(())
            }
            AccountCmd::Rename {
                provider,
                id,
                label,
            } => {
                let store = gw::creds::Store::load(&cfg.state_dir)?;
                let account_id = store.rename(&provider, &id, &label)?;
                store.save()?;
                gw::ui::ok(&format!("{provider}/{account_id}: renamed to {label}; restart a running gateway to apply"));
                Ok(())
            }
            AccountCmd::Remove { provider, id, json } => {
                gw::login::cli::remove(&provider, &id, json, &cfg.state_dir)
            }
        },
    }
}

/// One line per provider, accounts grouped by state, then one hint per action needed.
fn accounts(state_dir: &Path, emails: bool) -> anyhow::Result<(Vec<String>, Vec<String>)> {
    let all = gw::creds::Store::load(state_dir)?.all();
    let now = gw::login::now_secs();
    // provider -> state -> names; "" is the usable group and sorts first.
    let mut by: std::collections::BTreeMap<&str, std::collections::BTreeMap<String, Vec<String>>> =
        Default::default();
    // opencode serves its free models without a login.
    if !all.iter().any(|e| e.provider == "opencode") {
        by.entry("opencode")
            .or_default()
            .insert(String::new(), vec!["free tier (no login)".into()]);
    }
    let mut login = false;
    let mut hints = Vec::new();
    let mut recheck: Option<u64> = None;
    for e in &all {
        // An expired mark is only awaiting its recheck on the next request.
        let keyed = matches!(e.credential, gw::creds::Secret::ApiKey { .. });
        let state = match (
            e.needs_reauth,
            e.paused,
            e.disabled_until.filter(|until| *until > now),
        ) {
            (true, ..) => {
                login = true;
                "needs login".to_owned()
            }
            _ if keyed && !gw::login::cli::KEY_PROVIDERS.contains(&e.provider.as_str()) => {
                let api = format!("{}-api", e.provider);
                hints.push(if gw::login::cli::KEY_PROVIDERS.contains(&api.as_str()) {
                    format!(
                        "{} cannot use a key: gw login {api} --key, then gw account remove {} {}",
                        e.provider, e.provider, e.id
                    )
                } else {
                    format!(
                        "{} cannot use a key: gw account remove {} {}",
                        e.provider, e.provider, e.id
                    )
                });
                "unusable key".to_owned()
            }
            (_, true, _) => "paused".to_owned(),
            (.., Some(until)) => {
                let left = until.saturating_sub(now);
                recheck = Some(recheck.map_or(left, |r| r.max(left)));
                "disabled by provider".to_owned()
            }
            _ => String::new(),
        };
        let name = e.label.as_deref().unwrap_or(&e.id);
        let kind = match e.credential {
            gw::creds::Secret::ApiKey { .. } => " (key)",
            _ => "",
        };
        let email = match e.email() {
            Some(email) if emails => format!(" <{email}>"),
            _ => String::new(),
        };
        by.entry(&e.provider)
            .or_default()
            .entry(state)
            .or_default()
            .push(format!("{name}{kind}{email}"));
    }
    let lines = by
        .into_iter()
        .map(|(provider, states)| {
            let groups: Vec<String> = states
                .into_iter()
                .map(|(state, names)| match state.as_str() {
                    "" => names.join(", "),
                    _ => format!("{state}: {}", names.join(", ")),
                })
                .collect();
            format!("{provider}: {}", groups.join("; "))
        })
        .collect();
    if login {
        hints.push("log in again: gw login --expired".to_owned());
    }
    if let Some(left) = recheck {
        let when = match left {
            0 => "on the next request".to_owned(),
            left => format!("within {}", gw::quota::duration(left)),
        };
        hints.push(format!(
            "disabled accounts recheck {when}, or now: gw account recheck <provider> <account>"
        ));
    }
    Ok((lines, hints))
}

/// Ask the running gateway for its model list (raw JSON body).
async fn fetch_models(cfg: &gw::config::Config, pinned: bool) -> anyhow::Result<Vec<u8>> {
    let mut req = reqwest::Client::new()
        .get(format!("{}/models", gw::connect::default_url(cfg.listen)))
        .query(&[
            ("accounts", if pinned { "1" } else { "0" }),
            ("status", "1"),
            ("local", "1"),
        ]);
    if let Some(key) = read_key(cfg.api_key_file.as_deref())? {
        req = req.bearer_auth(key);
    }
    let response = req
        .send()
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "gateway not reachable at {}: {}; is `gw serve` running?",
                cfg.listen,
                if e.is_connect() {
                    "connection refused".to_owned()
                } else {
                    e.to_string()
                }
            )
        })?
        .error_for_status()?;
    let serving = response
        .headers()
        .get("x-gw-state-dir")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    if let Some(dir) = serving.filter(|dir| std::path::Path::new(dir) != cfg.state_dir) {
        anyhow::bail!(
            "the gateway on {} uses state dir {dir}, not {}; pass the same --config",
            cfg.listen,
            cfg.state_dir.display()
        );
    }
    Ok(response.bytes().await?.to_vec())
}

async fn model_ids(cfg: &gw::config::Config) -> anyhow::Result<Vec<String>> {
    let body: serde_json::Value = serde_json::from_slice(&fetch_models(cfg, false).await?)?;
    Ok(body["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect())
}

/// `gw models --refresh`: fetch live lists from the providers, save them, and bring every
/// connected agent's model list up to date.
async fn refresh_models(cfg: &gw::config::Config, selected: Option<&str>) -> anyhow::Result<()> {
    // Authenticate the catalog request before changing discovery state.
    model_ids(cfg).await?;
    let mut failed = false;
    for (provider, result) in gw::discover::refresh_provider(cfg, selected).await? {
        match result {
            Ok(count) => gw::ui::ok(&format!("{provider}: {count} models")),
            Err(e) => {
                failed = true;
                gw::ui::warn(&format!("{provider}: {e:#}"));
            }
        }
    }
    let agents = gw::connect::connected(&cfg.state_dir)?;
    if agents.is_empty() {
        anyhow::ensure!(
            !failed,
            "model refresh failed; previous model lists were retained for failed accounts"
        );
        return Ok(());
    }
    // The running gateway has to re-read the saved lists before it can serve them.
    let opts = gw::connect::Connect {
        url: gw::connect::default_url(cfg.listen),
        key: read_key(cfg.api_key_file.as_deref())?,
        dry_run: false,
        models: model_ids(cfg).await?,
        state_dir: cfg.state_dir.clone(),
    };
    let home = gw::connect::home()?;
    for agent in agents {
        report(gw::connect::connect(&agent, &opts, &home)?);
    }
    anyhow::ensure!(!failed, "model refresh partially failed; successful results were synchronized and previous lists retained for failed accounts");
    Ok(())
}

/// `gw models`: ask the running gateway what it serves.
async fn models(
    cfg: &gw::config::Config,
    json: bool,
    pinned: bool,
    filter: Option<&str>,
) -> anyhow::Result<()> {
    let mut body: serde_json::Value = serde_json::from_slice(&fetch_models(cfg, pinned).await?)?;
    if let Some(text) = filter {
        if let Some(rows) = body["data"].as_array_mut() {
            rows.retain(|m| m["id"].as_str().is_some_and(|id| id.contains(text)));
        }
    }
    if json {
        println!("{body}");
        return Ok(());
    }
    let rows = body["data"].as_array().map_or(&[][..], Vec::as_slice);
    if rows.is_empty() && filter.is_some() {
        anyhow::bail!("no model matches that text; run `gw models` for the full list");
    }
    for row in rows {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        match row["gw_unavailable"].as_str() {
            Some(why) => println!("{id}  (unavailable: {why})"),
            None => println!("{id}"),
        }
    }
    Ok(())
}

/// Per-account model availability from the last discovery, one row per model.
fn account_models(cfg: &gw::config::Config) -> anyhow::Result<()> {
    let saved = gw::discover::load_accounts(&cfg.state_dir);
    if saved.is_empty() {
        anyhow::bail!("nothing discovered yet; run `gw models --refresh`");
    }
    let mut cells: Vec<Vec<String>> = Vec::new();
    for (provider, accounts) in &saved {
        let all: std::collections::BTreeSet<&String> = accounts.values().flatten().collect();
        for model in all {
            let who: Vec<&str> = accounts
                .iter()
                .filter(|(_, ids)| ids.contains(model))
                .map(|(name, _)| name.as_str())
                .collect();
            let who = if who.len() == accounts.len() {
                "all".to_owned()
            } else {
                who.join(", ")
            };
            cells.push(vec![provider.clone(), model.clone(), who]);
        }
    }
    let ui = gw::ui::Ui::from_env();
    println!(
        "{}",
        ui.render_table(
            &["provider", "model", "accounts"],
            &views(&cells).iter().map(Vec::as_slice).collect::<Vec<_>>()
        )
    );
    Ok(())
}

/// `gw setup`: detect coding tools, let the user pick, connect them with the model list.
async fn setup(
    cfg: gw::config::Config,
    config: Option<&Path>,
    yes: bool,
    dry_run: bool,
) -> anyhow::Result<()> {
    let home = gw::connect::home()?;
    let url = gw::connect::default_url(cfg.listen);
    if !dry_run && gw::service::available() {
        install_service(&cfg, &home, config, yes).await?;
    }
    let models = match model_ids(&cfg).await {
        Ok(models) => models,
        Err(e) => anyhow::bail!("{e:#}\nstart it first: gw serve"),
    };
    let (accounts, _) = accounts(&cfg.state_dir, false)?;
    gw::ui::heading("Gateway");
    gw::ui::ok(&format!("{url}: running, {} models", models.len()));
    for line in &accounts {
        gw::ui::info(line);
    }
    let state_dir = cfg.state_dir.clone();
    connect_tools(cfg, &home, url, models, yes, dry_run).await?;
    offer_subagents(&state_dir, &home, yes, dry_run)
}

/// Let the user pick the coding tools to connect, then connect them.
async fn connect_tools(
    cfg: gw::config::Config,
    home: &Path,
    url: String,
    models: Vec<String>,
    yes: bool,
    dry_run: bool,
) -> anyhow::Result<()> {
    let found = gw::connect::detect(home);
    if found.is_empty() {
        gw::ui::warn("no coding tools found (looked for pi, opencode, claude, codex)");
        return Ok(());
    }
    gw::ui::heading("Coding tools");
    for (i, agent) in found.iter().enumerate() {
        gw::ui::info(&format!("{}. {agent}", i + 1));
    }
    let chosen: Vec<&str> = if yes {
        found.clone()
    } else {
        let answer = gw::ui::prompt("Connect which? (numbers like 1,3; Enter for all; n for none)");
        match answer.as_str() {
            "" => found.clone(),
            "n" | "none" => Vec::new(),
            list => list
                .split(',')
                .filter_map(|n| n.trim().parse::<usize>().ok())
                .filter_map(|n| n.checked_sub(1).and_then(|i| found.get(i)).copied())
                .collect(),
        }
    };
    if chosen.is_empty() {
        gw::ui::info("nothing selected");
        return Ok(());
    }
    let key_file = cfg.api_key_file.clone();
    let opts = gw::connect::Connect {
        url,
        key: read_key(key_file.as_deref())?,
        dry_run,
        models,
        state_dir: cfg.state_dir,
    };
    if !yes && !dry_run {
        for agent in &chosen {
            report(gw::connect::connect(
                agent,
                &gw::connect::Connect {
                    dry_run: true,
                    ..opts.clone()
                },
                home,
            )?);
        }
        if !gw::ui::confirm("Apply?", true) {
            return Ok(());
        }
    }
    for agent in chosen {
        report(gw::connect::connect(agent, &opts, home)?);
    }
    Ok(())
}

/// Offer to move pi's subagents from whatever model they name onto a gw combo.
fn offer_subagents(state_dir: &Path, home: &Path, yes: bool, dry_run: bool) -> anyhow::Result<()> {
    if !gw::connect::connected(state_dir)?.iter().any(|a| a == "pi") {
        return Ok(());
    }
    let model = gw::connect::SUBAGENT_MODEL;
    let pending = gw::connect::point_subagents(home, model, true)?;
    if pending.is_empty() {
        return Ok(());
    }
    gw::ui::heading("pi subagents");
    report(pending);
    if !dry_run && (yes || gw::ui::confirm("Run pi subagents on gw?", true)) {
        gw::connect::point_subagents(home, model, false)?;
    }
    Ok(())
}

/// Offer to run the gateway as a systemd user service, then make sure it is up.
async fn install_service(
    cfg: &gw::config::Config,
    home: &Path,
    config: Option<&Path>,
    yes: bool,
) -> anyhow::Result<()> {
    use gw::service;
    let text = service::unit(&service::exe()?, config);
    let installed = std::fs::read_to_string(service::unit_path(home)).is_ok();
    if !installed {
        if model_ids(cfg).await.is_ok() {
            gw::ui::hint(
                "gw is already running by hand; stop it and rerun setup to install the service",
            );
            return Ok(());
        }
        if !yes && !gw::ui::confirm("Run gw as a user service (starts at login)?", true) {
            return Ok(());
        }
    }
    let changed = service::write(home, &text)?;
    service::systemctl(&["daemon-reload"])?;
    service::systemctl(&["enable", "--quiet", service::NAME])?;
    service::systemctl(&[if changed { "restart" } else { "start" }, service::NAME])?;
    for _ in 0..20 {
        if model_ids(cfg).await.is_ok() {
            gw::ui::ok(&format!("service {}: running", service::NAME));
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    anyhow::bail!(
        "service {} did not come up; see: journalctl --user -u gw",
        service::NAME
    )
}

fn report(lines: Vec<String>) {
    for line in lines {
        println!("{line}");
    }
}

/// `gw status`: connected agents, accounts, local usage and subscription quota.
async fn status(
    cfg: &gw::config::Config,
    since: &str,
    refresh: bool,
    emails: bool,
    json: bool,
) -> anyhow::Result<()> {
    let state_dir = &cfg.state_dir;
    let seconds = parse_window(since)?;
    let mut rows =
        gw::store::Store::usage_summary_readonly(state_dir, gw::store::now_secs() - seconds)?;
    gw::store::label_accounts(&mut rows, state_dir)?;
    // Status reads the last fetch; only `--refresh` (or having none yet) asks the providers.
    let (windows, failures, fetched_at) = match gw::quota::saved(cfg).filter(|_| !refresh) {
        Some((windows, at)) => (windows, Vec::new(), at),
        None => {
            let (windows, failures) = gw::quota::load(cfg, true).await?;
            (windows, failures, gw::login::now_secs())
        }
    };

    if json {
        // Hand-rolled so the shape stays stable.
        let usage: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "provider": row.provider,
                    "model": row.model,
                    "account": row.account,
                    "requests": row.requests,
                    "errors": row.errors,
                    "input": row.input,
                    "cached_read": row.cached_read,
                    "cache_write": row.cache_write,
                    "output": row.output,
                    "cache_read_share": row.cache_read_share,
                })
            })
            .collect();
        let quota: Vec<serde_json::Value> = windows
            .iter()
            .map(|w| {
                serde_json::json!({
                    "provider": w.provider,
                    "account": w.account,
                    "window": w.name,
                    "used_percent": w.used_percent,
                    "resets_at": w.resets_at,
                })
            })
            .collect();
        let out = serde_json::json!({ "usage": usage, "quota": quota });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    let ui = gw::ui::Ui::from_env();
    ui.heading("agents");
    report(gw::connect::status(&gw::connect::home()?, state_dir)?);
    let (lines, hints) = accounts(state_dir, emails)?;
    ui.heading("\naccounts");
    report(lines);
    for hint in hints {
        ui.hint(&hint);
    }
    if rows.is_empty() {
        println!("\nno usage in the last {since}");
    } else {
        // Group by provider, then model, busiest model and account first within each.
        let mut model_requests = std::collections::HashMap::new();
        for row in &rows {
            *model_requests
                .entry((row.provider.clone(), row.model.clone()))
                .or_insert(0) += row.requests;
        }
        let busy = |row: &gw::store::UsageSummary| {
            model_requests[&(row.provider.clone(), row.model.clone())]
        };
        rows.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then(busy(b).cmp(&busy(a)))
                .then(a.model.cmp(&b.model))
                .then(b.requests.cmp(&a.requests))
        });
        let prices = gw::pricing::Prices::saved_or_fetch(state_dir, refresh).await;
        let (headers, mut cells) = gw::metrics::stats_table(&rows, &prices);
        blank_repeats(&mut cells, 2);
        print!(
            "\n{}",
            ui.render_table(
                &headers,
                &views(&cells).iter().map(Vec::as_slice).collect::<Vec<_>>()
            )
        );
    }
    combos(cfg, state_dir, &ui, &windows);
    // Accounts that need a login are already flagged above; their figures are stale.
    let relogin: Vec<(String, String)> = gw::creds::Store::load(state_dir)?
        .all()
        .into_iter()
        .filter(|e| e.needs_reauth)
        .map(|e| (e.provider.clone(), e.label.unwrap_or(e.id)))
        .collect();
    let skip =
        |provider: &str, account: &str| relogin.iter().any(|(p, a)| p == provider && a == account);
    let mut windows: Vec<_> = windows
        .into_iter()
        .filter(|w| !skip(&w.provider, &w.account))
        .collect();
    windows.sort_by(|a, b| {
        (&a.provider, &a.account, &a.name).cmp(&(&b.provider, &b.account, &b.name))
    });
    if !windows.is_empty() {
        let now = gw::login::now_secs();
        let mut cells: Vec<Vec<String>> = windows
            .iter()
            .map(|w| {
                let stale = failures
                    .iter()
                    .any(|f| f.provider == w.provider && f.account == w.account);
                vec![
                    w.provider.clone(),
                    w.account.clone(),
                    w.name.clone(),
                    format!(
                        "{:.0}%{}",
                        w.used_percent,
                        if stale { " (stale)" } else { "" }
                    ),
                    w.resets_at.map_or_else(String::new, |at| {
                        gw::quota::duration(at.saturating_sub(now))
                    }),
                ]
            })
            .collect();
        blank_repeats(&mut cells, 2);
        let headers = ["provider", "account", "window", "used", "resets in"];
        let age = gw::login::now_secs().saturating_sub(fetched_at);
        let note = if age < 60 {
            "just now".to_owned()
        } else {
            format!(
                "{} ago; `gw status --refresh` updates it",
                gw::quota::duration(age)
            )
        };
        ui.heading(&format!("\nquota (fetched {note})"));
        print!(
            "{}",
            ui.render_table(
                &headers,
                &views(&cells).iter().map(Vec::as_slice).collect::<Vec<_>>()
            )
        );
    }
    for f in failures.iter().filter(|f| !skip(&f.provider, &f.account)) {
        gw::ui::warn(&format!(
            "quota: {} {}: {}",
            f.provider, f.account, f.message
        ));
    }
    Ok(())
}

/// `gw combo list|set|rm`. Edits apply when the gateway next starts.
async fn mcp_cmd(
    cfg: &gw::config::Config,
    config: Option<&Path>,
    cmd: McpCmd,
) -> anyhow::Result<()> {
    use gw::mcp::{edit, gateway, tokens};
    let path = gw::config::Config::path(config);
    let state = &cfg.state_dir;
    let applied = "applies to /mcp on the next request";
    match cmd {
        McpCmd::List { json } => {
            let counts = gateway::cached_counts(state);
            let servers = &cfg.mcp.servers;
            if json {
                let rows: Vec<serde_json::Value> = servers
                    .iter()
                    .map(|(name, s)| {
                        serde_json::json!({
                            "name": name,
                            "command": s.command,
                            "args": s.args,
                            "agents": s.agents,
                            "deny_tools": s.deny_tools,
                            "per_session": s.per_session,
                            "disabled": s.disabled,
                            "cached_tools": counts.get(name),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&rows)?);
                return Ok(());
            }
            if servers.is_empty() {
                println!("no MCP servers; add one with `gw mcp add <name> --agents pi -- <command> [args...]`");
                return Ok(());
            }
            let rows: Vec<[String; 5]> = servers
                .iter()
                .map(|(name, s)| {
                    let agents = match (s.disabled, s.agents.is_empty()) {
                        (true, _) => "disabled".to_owned(),
                        (_, true) => "nobody".to_owned(),
                        _ => s.agents.join(","),
                    };
                    let tools = counts.get(name).map_or("-".to_owned(), |n| n.to_string());
                    let mode = if s.per_session {
                        "per-session"
                    } else {
                        "shared"
                    };
                    let command = std::iter::once(&s.command)
                        .chain(&s.args)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" ");
                    [name.clone(), agents, tools, mode.to_owned(), command]
                })
                .collect();
            let refs: Vec<[&str; 5]> = rows
                .iter()
                .map(|r| [&*r[0], &*r[1], &*r[2], &*r[3], &*r[4]])
                .collect();
            let refs: Vec<&[&str]> = refs.iter().map(|r| &r[..]).collect();
            gw::ui::table(&["server", "agents", "tools", "mode", "command"], &refs);
            let tokens = tokens::load(state)?;
            if tokens.is_empty() {
                gw::ui::hint("no agent has an MCP token yet: `gw mcp token add pi`");
            }
            Ok(())
        }
        McpCmd::Add {
            name,
            agents,
            env,
            per_session,
            command,
        } => {
            let (program, args) = command.split_first().expect("required by clap");
            edit::add(
                &path,
                &name,
                &edit::NewServer {
                    command: program,
                    args,
                    env: &env,
                    agents: &agents,
                    per_session,
                },
            )?;
            gw::ui::ok(&format!("added mcp server {name}; {applied}"));
            if agents.is_empty() {
                gw::ui::hint(&format!(
                    "no agent can use it yet: `gw mcp allow pi {name}`"
                ));
            }
            Ok(())
        }
        McpCmd::Rm { name } => {
            edit::remove(&path, &name)?;
            gateway::forget(state, Some(&name));
            gw::ui::ok(&format!("removed mcp server {name}; {applied}"));
            Ok(())
        }
        McpCmd::Enable { name } => {
            edit::set_disabled(&path, &name, false)?;
            gw::ui::ok(&format!("enabled {name}; {applied}"));
            Ok(())
        }
        McpCmd::Disable { name } => {
            edit::set_disabled(&path, &name, true)?;
            gw::ui::ok(&format!("disabled {name}; {applied}"));
            Ok(())
        }
        McpCmd::Allow { agent, servers } => {
            edit::access(&path, &agent, &servers, true)?;
            gw::ui::ok(&format!(
                "{agent} may use {}; {applied}",
                servers.join(", ")
            ));
            Ok(())
        }
        McpCmd::Deny { agent, servers } => {
            edit::access(&path, &agent, &servers, false)?;
            gw::ui::ok(&format!(
                "{agent} may no longer use {}; {applied}",
                servers.join(", ")
            ));
            Ok(())
        }
        McpCmd::Token(TokenCmd::Add { agent }) | McpCmd::Token(TokenCmd::Rotate { agent }) => {
            let token = tokens::issue(state, &agent)?;
            // Printed once by design; only its hash is stored.
            println!("{token}");
            gw::ui::hint(&format!(
                "send it as `Authorization: Bearer <token>` to /mcp; it identifies {agent}"
            ));
            Ok(())
        }
        McpCmd::Token(TokenCmd::Rm { agent }) => {
            tokens::revoke(state, &agent)?;
            gw::ui::ok(&format!("deleted {agent}'s MCP token"));
            Ok(())
        }
        McpCmd::Token(TokenCmd::List) => {
            for agent in tokens::load(state)?.keys() {
                println!("{agent}");
            }
            Ok(())
        }
        McpCmd::Test { name } => {
            let server = cfg
                .mcp
                .servers
                .get(&name)
                .ok_or_else(|| anyhow::anyhow!("no mcp server named `{name}`"))?;
            let started = std::time::Instant::now();
            let child = gw::mcp::child::Child::start(&name, server).await?;
            let ready = started.elapsed();
            let tools = child.tools().await?;
            gateway::store(state, &name, &server.fingerprint(), &tools);
            gw::ui::ok(&format!(
                "{name}: {} tools, started in {} ms",
                tools.len(),
                ready.as_millis()
            ));
            Ok(())
        }
        McpCmd::Refresh { name } => {
            let n = gateway::forget(state, name.as_deref());
            gw::ui::ok(&format!(
                "forgot {n} cached tool list(s); the next tools/list refetches"
            ));
            Ok(())
        }
    }
}

async fn combo_cmd(
    cfg: &gw::config::Config,
    config: Option<&Path>,
    cmd: ComboCmd,
) -> anyhow::Result<()> {
    let path = gw::config::Config::path(config);
    match cmd {
        ComboCmd::List => {
            if cfg.combos.is_empty() {
                println!("no combos; create one with `gw combo set <name> <strategy> provider/model ...`");
            } else {
                let windows = gw::quota::saved(cfg).map(|s| s.0).unwrap_or_default();
                combos(cfg, &cfg.state_dir, &gw::ui::Ui::from_env(), &windows);
            }
            return Ok(());
        }
        ComboCmd::Set {
            name,
            strategy,
            targets,
        } => {
            let strategy = gw::combo::Strategy::parse(&strategy).expect("checked by clap");
            let targets = targets
                .iter()
                .map(|t| gw::combo_edit::parse_target(t))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let known = model_ids(cfg).await.unwrap_or_default();
            for t in &targets {
                if !known.is_empty()
                    && !known
                        .iter()
                        .any(|m| m == &format!("{}/{}", t.provider, t.model) || m == &t.model)
                {
                    eprintln!(
                        "warning: `{}/{}` is not in `gw models`",
                        t.provider, t.model
                    );
                }
            }
            gw::combo_edit::set(&path, &name, strategy, &targets)?;
            println!("saved combo/{name}");
        }
        ComboCmd::Rm { name } => {
            gw::combo_edit::remove(&path, &name)?;
            println!("removed combo/{name}");
        }
    }
    println!("restart `gw serve` to apply");
    Ok(())
}

/// Combos as a table, one row per target in the order they are tried.
fn combos(
    cfg: &gw::config::Config,
    state_dir: &Path,
    ui: &gw::ui::Ui,
    windows: &[gw::quota::Window],
) {
    if cfg.combos.is_empty() {
        return;
    }
    let prices = gw::pricing::Prices::cached(state_dir);
    let mut cells: Vec<Vec<String>> = Vec::new();
    for (name, combo) in &cfg.combos {
        let mut targets: Vec<_> = combo.targets.iter().collect();
        if combo.strategy == gw::combo::Strategy::QuotaAware {
            let room = |t: &gw::combo::Target| {
                gw::quota::headroom(windows, &t.provider, &t.model).unwrap_or(-1.0)
            };
            targets.sort_by(|a, b| room(b).total_cmp(&room(a)));
        }
        if combo.strategy == gw::combo::Strategy::Cheapest {
            targets.sort_by(|a, b| {
                prices
                    .rank(&a.provider, &a.model)
                    .total_cmp(&prices.rank(&b.provider, &b.model))
            });
        }
        for (i, t) in targets.iter().enumerate() {
            let first = i == 0;
            cells.push(vec![
                if first {
                    format!("combo/{name}")
                } else {
                    String::new()
                },
                if first {
                    combo.strategy.name().to_owned()
                } else {
                    String::new()
                },
                (i + 1).to_string(),
                match &t.account {
                    Some(account) => format!("{}@{account}", t.provider),
                    None => t.provider.clone(),
                },
                t.model.clone(),
            ]);
        }
    }
    let headers = ["combo", "strategy", "#", "provider", "model"];
    print!(
        "\n{}",
        ui.render_table(
            &headers,
            &views(&cells).iter().map(Vec::as_slice).collect::<Vec<_>>()
        )
    );
}

/// Blank a leading cell that repeats the row above, for the first `depth` columns.
fn blank_repeats(cells: &mut [Vec<String>], depth: usize) {
    for row in (1..cells.len()).rev() {
        let same = (0..depth)
            .take_while(|&col| cells[row][col] == cells[row - 1][col])
            .count();
        for cell in &mut cells[row][..same] {
            cell.clear();
        }
    }
}

fn views(cells: &[Vec<String>]) -> Vec<Vec<&str>> {
    cells
        .iter()
        .map(|row| row.iter().map(String::as_str).collect())
        .collect()
}

/// `24h`, `7d`, `90m`, `45s`, or a bare count of seconds.
fn parse_window(text: &str) -> anyhow::Result<i64> {
    let text = text.trim();
    let (value, unit) = text.split_at(text.len().saturating_sub(1));
    let scale = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "" => 1,
        _ => anyhow::bail!("unknown window unit in {text:?}; use s, m, h or d"),
    };
    let count: i64 = if unit.is_empty() {
        text.parse()?
    } else {
        value.parse()?
    };
    Ok(count.saturating_mul(scale))
}

/// Read the gateway key, if any; a missing file is an error, a missing option is not.
fn read_key(path: Option<&Path>) -> anyhow::Result<Option<String>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let key = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?
        .trim()
        .to_string();
    if key.is_empty() {
        anyhow::bail!("{}: empty key", path.display());
    }
    Ok(Some(key))
}

#[cfg(test)]
mod tests {
    #[test]
    fn blank_repeats_keeps_only_the_first_of_each_group() {
        let mut cells: Vec<Vec<String>> = [
            ["a", "x", "1"],
            ["a", "x", "2"],
            ["a", "y", "3"],
            ["b", "y", "4"],
        ]
        .iter()
        .map(|r| r.iter().map(|c| (*c).to_owned()).collect())
        .collect();
        super::blank_repeats(&mut cells, 2);
        let got: Vec<Vec<&str>> = cells
            .iter()
            .map(|r| r.iter().map(String::as_str).collect())
            .collect();
        assert_eq!(
            got,
            [
                ["a", "x", "1"],
                ["", "", "2"],
                ["", "y", "3"],
                ["b", "y", "4"]
            ]
        );
    }
}

#[cfg(test)]
mod service_tests {
    #[test]
    fn service_command_matrix() {
        use clap::Parser;
        for args in [
            vec!["status"],
            vec!["account", "list"],
            vec!["login", "anthropic", "--no-browser"],
            vec!["models", "--refresh", "--provider", "anthropic"],
            vec!["combo", "list"],
            vec!["mcp", "list"],
            vec!["mcp", "token", "list"],
            vec!["mcp", "refresh"],
        ] {
            let cli = super::Cli::try_parse_from(std::iter::once("gw").chain(args)).unwrap();
            assert!(super::service_command(&cli.cmd));
        }
        for args in [
            vec!["serve"],
            vec!["restart"],
            vec!["setup"],
            vec!["connect", "pi"],
            vec!["combo", "rm", "example"],
            vec!["mcp", "rm", "example"],
        ] {
            let cli = super::Cli::try_parse_from(std::iter::once("gw").chain(args)).unwrap();
            assert!(!super::service_command(&cli.cmd));
        }
    }

    #[test]
    fn service_flag_preserves_positional_values() {
        let args =
            ["--service", "login", "openai", "--", "--service"].map(std::ffi::OsString::from);
        assert_eq!(
            super::service_args(args),
            ["login", "openai", "--", "--service"].map(std::ffi::OsString::from)
        );
    }
}
