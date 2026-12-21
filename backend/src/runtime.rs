use anyhow::{Context, Result};
use dispatch2::DispatchQueue;
use serde::Serialize;
use std::{
    future::Future,
    path::PathBuf,
    sync::{
        atomic::{AtomicI32, Ordering},
        Arc, LazyLock,
    },
};
use tokio::{runtime::Runtime, task::JoinHandle};

static EXECUTOR: LazyLock<Runtime> =
    LazyLock::new(|| Runtime::new().expect("start engine executor"));

pub fn spawn<F: Future + Send + 'static>(future: F) -> JoinHandle<F::Output>
where
    F::Output: Send + 'static,
{
    EXECUTOR.spawn(future)
}

pub fn spawn_blocking<F: FnOnce() -> R + Send + 'static, R: Send + 'static>(f: F) -> JoinHandle<R> {
    EXECUTOR.spawn_blocking(f)
}

pub fn block_on<F: Future>(future: F) -> F::Output {
    EXECUTOR.block_on(future)
}

#[derive(Clone)]
pub struct Backend(Arc<Services>);
struct Services {
    state: state::TypeMap![Send + Sync],
    paths: Paths,
    exit: AtomicI32,
}

impl Backend {
    pub fn new() -> Self {
        Self(Arc::new(Services {
            state: <state::TypeMap![Send + Sync]>::new(),
            paths: Paths,
            exit: AtomicI32::new(-1),
        }))
    }

    pub fn manage<T: Send + Sync + 'static>(&self, service: T) -> bool {
        self.0.state.set(service)
    }
    pub fn try_state<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.0.state.try_get()
    }
    pub fn state<T: Send + Sync + 'static>(&self) -> &T {
        self.0.state.get()
    }
    pub fn path(&self) -> &Paths {
        &self.0.paths
    }
    pub fn emit(&self, name: &str, payload: impl Serialize) -> Result<()> {
        let bus = self.state::<Arc<crate::events::UiEventBus>>();
        if name == "model-state-changed" {
            bus.publish_model_state_changed();
        } else {
            bus.publish_backend_event(name, serde_json::to_value(payload)?);
        }
        Ok(())
    }
    pub fn run_on_main_thread(&self, action: impl FnOnce() + Send + 'static) -> Result<()> {
        if objc2::MainThreadMarker::new().is_some() {
            action();
        } else {
            DispatchQueue::main().exec_async(action);
        }
        Ok(())
    }
    pub fn exit(&self, code: i32) {
        self.0.exit.store(code, Ordering::Release);
    }

    // Main-queue input and pasteboard callbacks require a live CFRunLoop even without a GUI.
    pub fn run_until_exit(&self) -> Result<i32> {
        use objc2_app_kit::{NSApplication, NSEventMask};
        use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
        let application =
            NSApplication::sharedApplication(objc2::MainThreadMarker::new().expect("main thread"));
        let parent = std::env::var("HANDY_PARENT_PID")
            .ok()
            .map(|pid| pid.parse::<u32>())
            .transpose()?;
        let stopping = Arc::new(std::sync::atomic::AtomicBool::new(false));
        for sig in [libc::SIGINT, libc::SIGTERM] {
            signal_hook::flag::register(sig, stopping.clone())?;
        }
        loop {
            let code = self.0.exit.load(Ordering::Acquire);
            if code >= 0 {
                return Ok(code);
            }
            if stopping.load(Ordering::Relaxed)
                || parent.is_some_and(|pid| std::os::unix::process::parent_id() != pid)
            {
                return Ok(0);
            }
            objc2::rc::autoreleasepool(|_| {
                let deadline = NSDate::dateWithTimeIntervalSinceNow(0.25);
                if let Some(event) = application.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&deadline),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                ) {
                    application.sendEvent(&event);
                }
            });
        }
    }
}

pub struct Paths;
impl Paths {
    pub fn home_dir(&self) -> Result<PathBuf> {
        std::env::home_dir().context("home directory unavailable")
    }
    pub fn app_data_dir(&self) -> Result<PathBuf> {
        Ok(self
            .home_dir()?
            .join("Library/Application Support/com.pais.handy"))
    }
    pub fn app_log_dir(&self) -> Result<PathBuf> {
        Ok(self.home_dir()?.join("Library/Logs/com.pais.handy"))
    }
    pub fn resource_dir(&self) -> Result<PathBuf> {
        let exe = std::env::current_exe()?;
        if let Some(dir) = exe.parent().filter(|dir| dir.ends_with("Contents/MacOS")) {
            return Ok(dir.with_file_name("Resources"));
        }
        Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")))
    }
}
