//! Everything that can wait on a disk, a process or a network. The window
//! sends jobs here and keeps drawing.
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{Receiver, Sender, channel},
    time::Duration,
};

use rustysky::{
    config::{
        AppConfig, CredentialsStore, EnvFileStore, MemorySnapshot, MemoryStore, ProviderConfig,
        default_config_dir,
        persist::{PreferencesPatch, save_preferences, save_runtime_settings_patch},
    },
    connect::HostKind,
    daemon::{DaemonIpc, IpcRequest, IpcResponse, LocalIpcClient, RuntimeSettingsPatch},
};

use crate::model::{self, KeyStatus, Role};

pub const HOSTS: [(HostKind, &str, &str); 5] = [
    (HostKind::ClaudeCode, "claude-code", "Claude Code"),
    (HostKind::Codex, "codex", "Codex"),
    (HostKind::Cursor, "cursor", "Cursor"),
    (HostKind::OpenCode, "opencode", "OpenCode"),
    (HostKind::Antigravity, "antigravity", "Antigravity"),
];

pub enum Job {
    Refresh,
    KeyStatus(Role, ProviderConfig),
    FindModels(Role, ProviderConfig, String),
    SaveModel(Role, Option<(String, ProviderConfig)>, String),
    SaveFallback(String, ProviderConfig, String),
    Preferences(PreferencesPatch),
    Live(RuntimeSettingsPatch),
    Connect(usize, bool),
    ReadMemory,
    SaveMemory(MemorySnapshot),
    ResetMemory,
    Restart,
}

pub enum Done {
    Config(Box<AppConfig>),
    Running(bool),
    Hosts([bool; HOSTS.len()]),
    Key(Role, KeyStatus),
    Models(Role, Vec<String>),
    Memory(Option<MemorySnapshot>),
    Notice(String),
    Failed(String),
    /// The running agent still uses the previous configuration.
    NeedsRestart,
    Idle,
}

pub struct Worker {
    path: PathBuf,
    explicit: bool,
    store: EnvFileStore,
    runtime: tokio::runtime::Runtime,
    http: reqwest::Client,
    out: Sender<Done>,
    wake: Box<dyn Fn() + Send>,
}

type Outcome = Result<(), String>;

pub fn spawn(
    path: PathBuf,
    explicit: bool,
    wake: impl Fn() + Send + 'static,
) -> Result<(Sender<Job>, Receiver<Done>), String> {
    let root = default_config_dir().ok_or("Home directory unavailable")?;
    let (jobs, inbox) = channel();
    let (out, done) = channel();
    let worker = Worker {
        path,
        explicit,
        store: EnvFileStore::new(root.join("env")),
        runtime: tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?,
        // A redirect must never carry a key to another host.
        http: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| e.to_string())?,
        out,
        wake: Box::new(wake),
    };
    std::thread::Builder::new()
        .name("settings-worker".into())
        .spawn(move || {
            for job in inbox {
                if let Err(error) = worker.run(job) {
                    worker.tell(Done::Failed(error));
                }
                worker.tell(Done::Idle);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((jobs, done))
}

/// The engine ships beside this window.
fn engine() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(exe.with_file_name(format!("rustysky{}", std::env::consts::EXE_SUFFIX)))
}

impl Worker {
    fn tell(&self, done: Done) {
        let _ = self.out.send(done);
        (self.wake)();
    }

    fn run(&self, job: Job) -> Outcome {
        match job {
            Job::Refresh => self.refresh()?,
            Job::KeyStatus(role, provider) => {
                self.tell(Done::Key(role, model::key_status(&self.store, &provider)));
            }
            Job::FindModels(role, provider, key) => {
                let names = self.runtime.block_on(self.models(&provider, &key))?;
                self.tell(Done::Notice(match names.len() {
                    0 => "Connected, but the service lists no models".into(),
                    1 => "Connected. 1 model found".into(),
                    n => format!("Connected. {n} models found"),
                }));
                self.tell(Done::Models(role, names));
            }
            Job::SaveModel(role, choice, key) => {
                let app = model::save(&self.path, &self.store, role, choice, &key)?;
                self.tell(Done::Config(Box::new(app)));
                self.applied_next_start("Saved");
            }
            Job::SaveFallback(name, provider, key) => {
                let app = model::save_fallback(&self.path, &self.store, name, provider, &key)?;
                self.tell(Done::Config(Box::new(app)));
                self.applied_next_start("Fallback saved");
            }
            Job::Preferences(patch) => {
                let app = save_preferences(&self.path, &patch).map_err(|e| e.to_string())?;
                self.tell(Done::Config(Box::new(app)));
                self.applied_next_start("Saved");
            }
            Job::Live(patch) => self.live(patch)?,
            Job::Connect(host, on) => self.connect(host, on)?,
            Job::ReadMemory | Job::SaveMemory(_) | Job::ResetMemory => {
                let root = default_config_dir().ok_or("Home directory unavailable")?;
                let app = model::load(&self.path)?;
                let store =
                    MemoryStore::new(root, &app.memory.profile).map_err(|e| e.to_string())?;
                let (draft, notice) = match job {
                    Job::SaveMemory(draft) => (draft, "Memory saved"),
                    Job::ResetMemory => {
                        let mut draft = store.load().map_err(|e| e.to_string())?;
                        draft.text.clear();
                        (draft, "Memory cleared")
                    }
                    _ => {
                        self.tell(Done::Memory(Some(store.load().map_err(|e| e.to_string())?)));
                        return Ok(());
                    }
                };
                if draft.profile != app.memory.profile {
                    return Err("Memory profile changed. Reopen the editor.".into());
                }
                store
                    .replace(draft.revision, draft.text.trim())
                    .map_err(|e| e.to_string())?;
                self.tell(Done::Memory(None));
                if app.memory.enabled
                    && self.running()
                    && !matches!(self.request(IpcRequest::MemoryReload), Some(IpcResponse::Memory { profile, .. }) if profile == draft.profile)
                {
                    self.tell(Done::NeedsRestart);
                    self.tell(Done::Notice(format!(
                        "{notice}. Restart to refresh the active session."
                    )));
                } else {
                    self.tell(Done::Notice(notice.into()));
                }
            }
            Job::Restart => self.restart()?,
        }
        Ok(())
    }

    fn refresh(&self) -> Outcome {
        self.tell(Done::Running(self.running()));
        self.tell(Done::Hosts(HOSTS.map(|(host, ..)| {
            host.default_path()
                .and_then(std::fs::read_to_string)
                .is_ok_and(|text| model::host_connected(&text))
        })));
        self.tell(Done::Config(Box::new(model::load(&self.path)?)));
        Ok(())
    }

    fn request(&self, request: IpcRequest) -> Option<IpcResponse> {
        let client = LocalIpcClient::connect_default();
        self.runtime
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), client.request(request)).await
            })
            .ok()?
            .ok()
    }

    fn running(&self) -> bool {
        self.request(IpcRequest::StatusCurrent).is_some()
    }

    fn applied_next_start(&self, notice: &str) {
        self.tell(Done::Notice(notice.into()));
        if self.running() {
            self.tell(Done::NeedsRestart);
        }
    }

    /// The running agent applies these at once and writes them itself.
    fn live(&self, patch: RuntimeSettingsPatch) -> Outcome {
        if matches!(
            self.request(IpcRequest::UpdateSettings(patch.clone())),
            Some(IpcResponse::Settings(_))
        ) {
            self.tell(Done::Notice("Applied".into()));
        } else {
            save_runtime_settings_patch(&self.path, &patch).map_err(|e| e.to_string())?;
            self.applied_next_start("Saved");
        }
        self.tell(Done::Config(Box::new(model::load(&self.path)?)));
        Ok(())
    }

    async fn models(&self, provider: &ProviderConfig, key: &str) -> Result<Vec<String>, String> {
        let list = model::listing(provider)?;
        let key = match key.trim() {
            "" => match self.store.resolve(provider) {
                Ok((secret, _)) => secret.map(|s| s.expose().to_owned()),
                Err(_) => return Err("Enter an API key first".into()),
            },
            typed => Some(typed.to_owned()),
        };
        let mut request = self.http.get(&list.url);
        if let Some(key) = key {
            let value = if list.header == "authorization" {
                format!("Bearer {key}")
            } else {
                key
            };
            let mut value = reqwest::header::HeaderValue::from_str(&value)
                .map_err(|_| "The API key contains characters that cannot be sent")?;
            value.set_sensitive(true);
            request = request.header(list.header, value);
        }
        if list.header == "x-api-key" {
            request = request.header("anthropic-version", "2023-06-01");
        }
        let response = request.send().await.map_err(|e| {
            if e.is_timeout() {
                "The service did not answer in time".to_owned()
            } else {
                // The error text would repeat the whole address.
                "Cannot reach the service. Check the address and that it is running.".to_owned()
            }
        })?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            return Err("The service refused the API key".into());
        }
        if !status.is_success() {
            return Err(format!("The service answered {status}"));
        }
        let body = response
            .json()
            .await
            .map_err(|_| "The service sent an unexpected answer")?;
        Ok(model::model_names(provider, &body))
    }

    fn command(&self, args: &[&str]) -> Result<Command, String> {
        let mut command = Command::new(engine()?);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if self.explicit {
            command.arg("--config").arg(&self.path);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        Ok(command)
    }

    fn finish(&self, args: &[&str]) -> Outcome {
        let output = self.command(args)?.output().map_err(|e| e.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if detail.is_empty() {
            format!("rustysky {} failed", args.join(" "))
        } else {
            detail
        })
    }

    /// The engine registers its own path, so it recognizes the entry later.
    fn connect(&self, host: usize, on: bool) -> Outcome {
        let (_, id, label) = HOSTS[host];
        self.finish(&[if on { "connect" } else { "disconnect" }, id])?;
        self.refresh()?;
        self.tell(Done::Notice(if on {
            format!("{label} can now use this computer. Restart {label} to load it.")
        } else {
            format!("{label} is disconnected")
        }));
        Ok(())
    }

    fn restart(&self) -> Outcome {
        if self.running() {
            self.request(IpcRequest::Shutdown);
            let end = std::time::Instant::now() + Duration::from_secs(10);
            while self.running() {
                if std::time::Instant::now() > end {
                    return Err("RustySky is still busy. Stop its work and try again.".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.finish(&["daemon", "start"])?;
        self.tell(Done::Running(true));
        self.tell(Done::Notice("RustySky is running".into()));
        Ok(())
    }
}

pub fn default_path() -> Option<PathBuf> {
    default_config_dir().map(|dir| dir.join("rustysky.toml"))
}

pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}
