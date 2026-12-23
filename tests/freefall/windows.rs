//! End-to-end control of two real Win32 buttons on a private fixture.
//! No global mouse events or desktop captures. Only these synthetic pixels
//! and the three test prompts may be sent to a real model.
use super::*;
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use rustysky::desktop::{
    Capabilities, CaptureRequest, DesktopBackend, DesktopError, InputEvent, MouseButton, Receipt,
};
use std::ptr::{null, null_mut};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BS_AUTOCHECKBOX, BS_PUSHLIKE, CreateWindowExW, DestroyWindow, SendMessageW,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WS_CHILD, WS_POPUP, WS_VISIBLE,
};

const ORIGINS: [(i32, i32); 2] = [(115, 25), (15, 125)];

struct Buttons {
    io: Arc<Harness>,
    host: isize,
    controls: [isize; 2],
}

impl Buttons {
    fn new(io: Arc<Harness>) -> Self {
        // This test uses the current-thread runtime for window ownership.
        // The parent stays hidden and never receives operating-system input.
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                windows_sys::core::w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                200,
                200,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            let controls = ORIGINS.map(|(x, y)| {
                let button = CreateWindowExW(
                    0,
                    windows_sys::core::w!("BUTTON"),
                    null(),
                    WS_CHILD | WS_VISIBLE | (BS_AUTOCHECKBOX | BS_PUSHLIKE) as u32,
                    x,
                    y,
                    70,
                    50,
                    hwnd,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!button.is_null());
                button as isize
            });
            Self {
                io,
                host: hwnd as isize,
                controls,
            }
        }
    }

    fn checked(&self) -> [bool; 2] {
        self.controls
            .map(|button| unsafe { SendMessageW(button as _, BM_GETCHECK, 0, 0) == 1 })
    }

    fn click(&self, x: i32, y: i32) -> Result<(), DesktopError> {
        for (index, (left, top)) in ORIGINS.into_iter().enumerate() {
            if (left..left + 70).contains(&x) && (top..top + 50).contains(&y) {
                let xy = (((y - top) << 16) | (x - left)) as isize;
                let target = self.controls[index] as _;
                let before = self.checked()[index];
                unsafe {
                    SendMessageW(target, WM_LBUTTONDOWN, 1, xy);
                    SendMessageW(target, WM_LBUTTONUP, 0, xy);
                }
                if self.checked()[index] == before {
                    return Err(DesktopError::Backend("Native button did not toggle".into()));
                }
                eprintln!(
                    "Win32 button {index} clicked at ({x},{y}). Toggle states {:?}",
                    self.checked()
                );
                return Ok(());
            }
        }
        Err(DesktopError::InvalidInput("Outside fixture buttons".into()))
    }
}

impl Drop for Buttons {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.host as _);
        }
    }
}

impl DesktopBackend for Buttons {
    fn observe(&self, request: CaptureRequest) -> BoxFuture<'_, Result<Observation, DesktopError>> {
        Box::pin(async move {
            let mut scene = self.io.observe(request).await?;
            scene.bounds = Rect {
                x: 0,
                y: 0,
                width: 200,
                height: 200,
            };
            if let Some(window) = &mut scene.active_window {
                window.bounds = Some(scene.bounds);
            }
            let mut frame = RgbaImage::from_pixel(200, 200, Rgba([249, 249, 249, 255]));
            for (index, (x, y)) in ORIGINS.into_iter().enumerate() {
                let color = if self.checked()[index] {
                    [12, 189, 65, 255]
                } else if index == 0 {
                    [23, 95, 239, 255]
                } else {
                    [233, 20, 32, 255]
                };
                image::imageops::replace(
                    &mut frame,
                    &RgbaImage::from_pixel(70, 50, Rgba(color)),
                    x.into(),
                    y.into(),
                );
            }
            scene.frame = Arc::new(frame);
            Ok(scene)
        })
    }

    fn apply(
        &self,
        id: u64,
        primitive: Primitive,
        token: CancellationToken,
    ) -> BoxFuture<'_, Result<Receipt, DesktopError>> {
        Box::pin(async move {
            if token.is_cancelled() {
                return Err(DesktopError::Cancelled);
            }
            match &primitive {
                Primitive::Click {
                    point,
                    button: MouseButton::Left,
                    count: 1,
                } => self.click((point.x * 200.) as i32, (point.y * 200.) as i32)?,
                _ => {
                    return Err(DesktopError::InvalidInput(
                        "Only isolated single clicks are accepted".into(),
                    ));
                }
            }
            self.io.apply(id, primitive, token).await
        })
    }

    fn capabilities(&self) -> Capabilities {
        self.io.capabilities()
    }
    fn events(&self) -> BoxStream<'static, Result<InputEvent, DesktopError>> {
        self.io.events()
    }
    fn release_all_inputs(&self) -> BoxFuture<'_, Result<(), DesktopError>> {
        self.io.release_all_inputs()
    }
}

async fn exercise(app: AppConfig, credentials: EnvFileStore) {
    let models = build_models_for_app(&app, &credentials).unwrap();
    let desk = Arc::new(Harness::default());
    let buttons = Arc::new(Buttons::new(desk.clone()));
    let control = rustysky::control::start_control(
        ControlConfig {
            execution_mode: app.control.execution_mode,
            ..config()
        },
        buttons.clone(),
        desk.clone(),
        None,
        models,
    )
    .await
    .unwrap();
    let job = Job { desk, control };
    let job = &job;
    let ask = |prompt: &'static str| async move {
        job.give(prompt).await;
        let state = timeout(Duration::from_secs(80), async {
            let mut last = None;
            loop {
                let state = job.state().await;
                let progress = job
                    .desk
                    .chat
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|c| c.progress.clone());
                if progress != last {
                    if let Some(ref status) = progress
                        && status.contains('·')
                    {
                        eprintln!("HUD route change {status}");
                    }
                    last = progress;
                }
                if state != SessionState::Running {
                    break state;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let status = job.control.status().await.unwrap();
        eprintln!("Task {prompt:?}, HUD replies {:?}", job.replies());
        assert_eq!(
            state,
            SessionState::Ready,
            "{:?} {:?}",
            status.failure,
            status.pause_cause
        );
    };
    ask("What color is the button at the upper right? Reply with just its color, no drawings.")
        .await;
    assert!(
        job.replies()
            .last()
            .unwrap()
            .to_lowercase()
            .contains("blue")
    );
    assert!(job.inputs().is_empty());
    ask("Click that button now.").await;
    assert_eq!(buttons.checked(), [true, false]);
    assert_eq!(job.inputs().len(), 1);
    ask("What color is that same button now? Reply with just its current color.").await;
    assert!(
        job.replies()
            .last()
            .unwrap()
            .to_lowercase()
            .contains("green")
    );
    assert_eq!(job.inputs().len(), 1);
    job.control.stop().await.unwrap();
}

#[tokio::test]
#[ignore = "requires engine/freefall/setup.py"]
async fn freefall_real_windows_click_after_quota() {
    let server = Server::start(vec![
        raw(
            "429 Too Many Requests",
            "application/json",
            r#"{"error":{"code":429,"details":[{"retryDelay":"120s"}]}}"#,
        ),
        gemini(&["say \"Blue\"\n"]),
        gemini(&["click 750 250\ndone \"Selected.\"\n"]),
        gemini(&["say \"Green\"\n"]),
    ])
    .await;
    let app = AppConfig::from_toml_str(&format!(
        r#"
        version = 1
        [control]
        engine = "freefall"
        freefall_fallbacks = [{{provider="gemini",model="gemini-3.5-flash-lite"}}]
        [routing]
        brain = "gemini"
        [providers.gemini]
        kind = "gemini-http"
        endpoint = "{}"
        api_key_env = "CARGO_PKG_NAME"
        model = "gemini-3.5-flash"
    "#,
        server.url
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    exercise(app, EnvFileStore::new(temp.path().join("env"))).await;
    assert_eq!(server.count(), 4);
}

#[tokio::test]
#[ignore = "uses actual OpenRouter quota after a local synthetic 429"]
async fn live_openrouter_windows_button() {
    openrouter_button("google/gemini-4-hydrogen").await;
}

#[tokio::test]
#[ignore = "uses the free OpenRouter vision route and two isolated native buttons"]
async fn live_free_vision_windows_button() {
    openrouter_button("particle-ai/particle-1:free").await;
}

async fn openrouter_button(model: &str) {
    let primary = Server::start(vec![raw(
        "429 Too Many Requests",
        "application/json",
        r#"{"error":{"code":429,"details":[{"retryDelay":"600s"}]}}"#,
    )])
    .await;
    let app = AppConfig::from_toml_str(&format!(
        r#"
        version = 1
        [control]
        engine = "freefall"
        execution_mode = "automatic"
        freefall_fallbacks = ["openrouter"]
        [routing]
        brain = "quota_fixture"
        [providers.quota_fixture]
        kind = "gemini-http"
        model = "gemini-3.5-flash"
        endpoint = "{}"
        api_key_env = "CARGO_PKG_NAME"
        [providers.openrouter]
        kind = "openai-compat"
        endpoint = "https://openrouter.ai/api/v1"
        model = "{model}"
        api_key_env = "OPENROUTER_API_KEY"
        reasoning_effort = "low"
        timeout_secs = 35
    "#,
        primary.url
    ))
    .unwrap();
    let root = rustysky::config::default_config_dir().unwrap();
    exercise(app, EnvFileStore::new(root.join("env"))).await;
    assert_eq!(primary.count(), 1);
}

#[tokio::test]
#[ignore = "uses the local Gemini and OpenRouter credentials with an isolated synthetic display"]
async fn live_gemini_to_free_vision_windows_button() {
    let app = AppConfig::from_toml_str(
        r#"
        version = 1
        [control]
        engine = "freefall"
        freefall_fallbacks = ["openrouter"]
        [routing]
        brain = "gemini"
        [providers.gemini]
        kind = "gemini-http"
        model = "gemini-3.5-flash"
        timeout_secs = 35
        [providers.openrouter]
        kind = "openai-compat"
        endpoint = "https://openrouter.ai/api/v1"
        model = "particle-ai/particle-1:free"
        api_key_env = "OPENROUTER_API_KEY"
        reasoning_effort = "low"
        timeout_secs = 35
    "#,
    )
    .unwrap();
    let root = rustysky::config::default_config_dir().unwrap();
    exercise(app, EnvFileStore::new(root.join("env"))).await;
}

#[tokio::test]
#[ignore = "uses account quota, isolated window and synthetic test pixels only"]
async fn live_automatic_multimodel_windows_button() {
    let app = AppConfig::from_toml_str(
        r#"
        version = 1
        [control]
        engine = "freefall"
        execution_mode = "automatic"
        freefall_fallbacks = [
          {provider="gemini",model="gemini-3.5-flash-lite"},
          {provider="gemini",model="gemini-3.1-flash-lite"},
          {provider="openrouter",model="google/gemma-4-31b-it:free"},
          {provider="openrouter",model="particle-ai/particle-1:free"}
        ]
        [routing]
        brain = "gemini"
        [providers.gemini]
        kind = "gemini-http"
        model = "gemini-3.5-flash"
        timeout_secs = 35
        [providers.openrouter]
        kind = "openai-compat"
        endpoint = "https://openrouter.ai/api/v1"
        model = "particle-ai/particle-1:free"
        reasoning_effort = "low"
        api_key_env = "OPENROUTER_API_KEY"
        timeout_secs = 35
    "#,
    )
    .unwrap();
    let root = rustysky::config::default_config_dir().unwrap();
    exercise(app, EnvFileStore::new(root.join("env"))).await;
}

#[tokio::test]
#[ignore = "uses actual Gemini quota and two isolated native buttons"]
async fn live_gemini_windows_button() {
    let app = AppConfig::from_toml_str(
        r#"
        version = 1
        [control]
        engine = "freefall"
        freefall_fallbacks = [
          {provider="gemini",model="gemini-3.5-flash-lite"},
          {provider="gemini",model="gemini-3.1-flash-lite"}
        ]
        [routing]
        brain = "gemini"
        [providers.gemini]
        kind = "gemini-http"
        model = "gemini-3.5-flash"
        timeout_secs = 35
    "#,
    )
    .unwrap();
    let root = rustysky::config::default_config_dir().unwrap();
    exercise(app, EnvFileStore::new(root.join("env"))).await;
}
