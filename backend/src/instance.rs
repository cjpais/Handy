use crate::{runtime::Backend, CliArgs};
use anyhow::{Context, Result};
use std::{
    fs::{self, File},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        net::UnixDatagram,
    },
    path::PathBuf,
};

#[derive(Clone, Copy)]
pub enum Request {
    Open,
    Toggle,
    PostProcess,
    EditSelection,
    Reedit,
    Cancel,
}

impl Request {
    pub fn from_args(args: &CliArgs) -> Self {
        if args.cancel {
            Self::Cancel
        } else if args.toggle_transcription {
            Self::Toggle
        } else if args.toggle_post_process {
            Self::PostProcess
        } else if args.toggle_edit_selection {
            Self::EditSelection
        } else if args.reedit_last {
            Self::Reedit
        } else {
            Self::Open
        }
    }
    pub fn dispatch(self, app: &Backend) {
        use crate::signal_handle::send_transcription_input;
        match self {
            Self::Open => crate::request_desktop_window(app, "settings"),
            Self::Toggle => send_transcription_input(app, "transcribe", "CLI"),
            Self::PostProcess => {
                send_transcription_input(app, "transcribe_with_post_process", "CLI")
            }
            Self::EditSelection => send_transcription_input(app, "edit_selection", "CLI"),
            Self::Reedit => crate::actions::reedit_last(app),
            Self::Cancel => crate::utils::cancel_current_operation(app),
        }
    }
}

pub struct Instance {
    _lock: File,
    path: PathBuf,
    socket: UnixDatagram,
}
impl Instance {
    pub fn acquire(app: &Backend, request: Request) -> Result<Option<Self>> {
        let dir = app.path().app_data_dir()?.join("run");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))?;
        let path = dir.join("engine.sock");
        match lock.try_lock() {
            Ok(()) => (),
            Err(std::fs::TryLockError::WouldBlock) => {
                let socket = UnixDatagram::unbound()?;
                socket.set_write_timeout(Some(std::time::Duration::from_secs(2)))?;
                socket
                    .send_to(&[request as u8], path)
                    .context("forward request to running engine")?;
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        }
        if matches!(request, Request::Cancel) {
            return Ok(None);
        }
        if path.exists() {
            fs::remove_file(&path)?;
        }
        let socket = UnixDatagram::bind(&path)?;
        Ok(Some(Self {
            _lock: lock,
            path,
            socket,
        }))
    }
    pub fn listen(&self, app: Backend) -> Result<()> {
        let socket = self.socket.try_clone()?;
        std::thread::Builder::new()
            .name("launch-requests".into())
            .spawn(move || {
                let mut byte = [0];
                while let Ok(n) = socket.recv(&mut byte) {
                    if n == 0 {
                        continue;
                    }
                    use Request::*;
                    if let Some(request) =
                        [Open, Toggle, PostProcess, EditSelection, Reedit, Cancel]
                            .into_iter()
                            .find(|r| *r as u8 == byte[0])
                    {
                        request.dispatch(&app);
                    }
                }
            })?;
        Ok(())
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
