//! SCM owns service lifetime. The handler only enqueues controls. Status is
//! published after binding the protected listener and draining the supervisor.
use mihomo_platform::{
    monitor::{Event, Monitor},
    paths::ProtectedDirectory,
    pipe::Listener,
};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::{
    runtime::Builder,
    sync::{mpsc, oneshot},
};
use windows_service::{
    define_windows_service,
    service::{
        PowerEventParam, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl,
        ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
        ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{
        self, ServiceControlHandlerResult as ControlResult, ServiceStatusHandle,
    },
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};

use crate::{Result, ServiceError, ipc_server, policy::Context, supervisor::Supervisor};
use ServiceState::{Running, StartPending, StopPending, Stopped};

define_windows_service!(service_entry, service_main);

static POLICY: OnceLock<PathBuf> = OnceLock::new();

enum Control {
    Stop,
    Power(Event),
}

fn control(code: ServiceControl, tx: &mpsc::UnboundedSender<Control>) -> ControlResult {
    let event = match code {
        ServiceControl::Shutdown | ServiceControl::Preshutdown | ServiceControl::Stop => {
            Control::Stop
        }
        ServiceControl::PowerEvent(PowerEventParam::Suspend) => Control::Power(Event::Suspended),
        ServiceControl::PowerEvent(
            PowerEventParam::ResumeSuspend
            | PowerEventParam::ResumeAutomatic
            | PowerEventParam::ResumeCritical,
        ) => Control::Power(Event::Resumed),
        ServiceControl::Interrogate | ServiceControl::PowerEvent(_) => {
            return ControlResult::NoError;
        }
        _ => return ControlResult::NotImplemented,
    };
    let _ = tx.send(event);
    ControlResult::NoError
}

fn status(
    handle: Option<ServiceStatusHandle>,
    current_state: ServiceState,
    checkpoint: u32,
    failed: bool,
) -> Result<()> {
    if let Some(handle) = handle {
        // windows-service marks SHUTDOWN and PRESHUTDOWN mutually exclusive.
        // Prefer the early notification and accept either in the callback.
        let controls_accepted = if current_state == Running {
            ServiceControlAccept::STOP
                | ServiceControlAccept::PRESHUTDOWN
                | ServiceControlAccept::POWER_EVENT
        } else {
            ServiceControlAccept::empty()
        };
        handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state,
            controls_accepted,
            exit_code: if failed {
                ServiceExitCode::ServiceSpecific(1)
            } else {
                ServiceExitCode::NO_ERROR
            },
            checkpoint,
            wait_hint: if checkpoint > 0 {
                Duration::from_secs(30)
            } else {
                Duration::ZERO
            },
            process_id: None,
        })?;
    }
    Ok(())
}

fn service_main(args: Vec<OsString>) {
    let name = args.into_iter().next();
    if let Err(e) = registered(name.as_ref().and_then(|s| s.to_str())) {
        crate::diagnostics::report("service terminated", &e);
        tracing::error!(error=%e,"service terminated");
    }
}

fn registered(name: Option<&str>) -> Result<()> {
    let name = name.ok_or(ServiceError::Policy)?;
    let (tx, rx) = mpsc::unbounded_channel();
    let handle = service_control_handler::register(name, move |code| control(code, &tx))?;
    status(Some(handle), StartPending, 1, false)?;
    let result = (|| {
        let ctx = Context::load(POLICY.get().ok_or(ServiceError::Policy)?)?;
        if !ctx.policy.service_name.eq_ignore_ascii_case(name) {
            return Err(ServiceError::Policy);
        }
        run(ctx, Some(handle), rx)
    })();
    status(Some(handle), Stopped, 0, result.is_err())?;
    result
}

fn run(
    ctx: Context,
    scm: Option<ServiceStatusHandle>,
    mut controls: mpsc::UnboundedReceiver<Control>,
) -> Result<()> {
    // A second policy/pipe or diagnostic invocation must not share cache.db.
    let _lease = ctx.lease_runtime()?;
    let runtime = Builder::new_multi_thread().enable_all().build()?;
    let ctx = Arc::new(ctx);
    let (_monitor, mut events) = Monitor::register()?;
    runtime.block_on(async move {
        let listener = Listener::bind(&ctx.policy.pipe_name, &ctx.policy.owner_sid)?;
        let (actor, handle) = Supervisor::new(ctx.clone());
        let (shutdown, stop) = oneshot::channel();
        let (tx, signals) = mpsc::unbounded_channel();
        status(scm, Running, 0, false)?;
        let mut task = tokio::spawn(actor.run(stop, signals));
        let result = {
            let server = ipc_server::serve(listener, ctx, handle);
            tokio::pin!(server);
            let ctrl_c = tokio::signal::ctrl_c();
            tokio::pin!(ctrl_c);
            loop {
                tokio::select! {
                    result = &mut server => break result,
                    _ = &mut task => return Err(ServiceError::Supervisor),
                    result = &mut ctrl_c, if scm.is_none() => break result.map_err(ServiceError::Io),
                    event = events.next() => match event {
                        Some(event) => { let _ = tx.send(event); }
                        None => break Err(ServiceError::Supervisor),
                    },
                    command = controls.recv() => match command {
                        Some(Control::Power(event)) => { let _ = tx.send(event); }
                        Some(Control::Stop) | None => break Ok(()),
                    },
                }
            }
        };
        let _ = shutdown.send(());
        let mut checkpoint = 1;
        let pending = status(scm, StopPending, checkpoint, false);
        loop {
            tokio::select! {
                done = &mut task => {
                    done.map_err(crate::diagnostics::failure("join supervisor", ServiceError::Supervisor))??;
                    break;
                }
                () = tokio::time::sleep(Duration::from_secs(5)) => {
                    checkpoint += 1;
                    let _ = status(scm, StopPending, checkpoint, false);
                }
            }
        }
        pending?;
        result
    })
}

fn install(name: &str, policy: &Path, start_type: ServiceStartType) -> Result<()> {
    let ctx = Context::load(policy)?;
    if name != ctx.policy.service_name {
        return Err(ServiceError::Policy);
    }
    let exe = std::env::current_exe()?;
    let parent = ProtectedDirectory::pin(exe.parent().ok_or(ServiceError::Policy)?)?;
    let _locked = parent.open_file(
        exe.file_name()
            .and_then(|s| s.to_str())
            .ok_or(ServiceError::Policy)?,
    )?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let service = manager.create_service(
        &ServiceInfo {
            name: name.into(),
            display_name: name.into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type,
            error_control: ServiceErrorControl::Normal,
            executable_path: exe,
            launch_arguments: vec!["run-service".into(), "--policy".into(), policy.into()],
            dependencies: vec![],
            account_name: None,
            account_password: None,
        },
        ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::DELETE,
    )?;
    let result = service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_hours(24)),
        reboot_msg: None,
        command: None,
        actions: Some(
            [5, 15, 60]
                .map(|s| ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(s),
                })
                .into(),
        ),
    });
    if let Err(e) = result {
        service.delete()?;
        return Err(e.into());
    }
    Ok(())
}

/// Stop before removing the SCM registration.
/// # Errors
/// Returns the SCM error or a timeout if the job hasn't drained in time.
pub fn uninstall(name: &str) -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(
        name,
        ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
    )?;
    let begin = Instant::now();
    let mut stopping = false;
    loop {
        match service.query_status()?.current_state {
            Stopped => break,
            StopPending => stopping = true,
            state if state != StartPending && !stopping => {
                service.stop()?;
                stopping = true;
            }
            _ => {}
        }
        if begin.elapsed() > Duration::from_secs(120) {
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    service.delete()?;
    Ok(())
}

/// Parse the process arguments. SCM start parameters never supply the policy.
/// # Errors
/// Rejects ambiguous command lines, unprotected paths and SCM failures.
pub fn execute(args: &[OsString]) -> Result<()> {
    let usage = ServiceError::Usage;
    match args {
        [cmd] if cmd == ipc_server::uwp::COMMAND => ipc_server::uwp::worker(),
        [cmd, flag, path] if cmd == "run-service" && flag == "--policy" => {
            let path = PathBuf::from(path);
            let ctx = Context::load(&path)?;
            POLICY.set(path).map_err(|_| ServiceError::Usage)?;
            service_dispatcher::start(&ctx.policy.service_name, service_entry)?;
            Ok(())
        }
        [cmd, flag, path] if cmd == "run-console" && flag == "--policy" => {
            let (_tx, rx) = mpsc::unbounded_channel();
            run(Context::load(Path::new(path))?, None, rx)
        }
        [cmd, n, name, p, path, options @ ..]
            if cmd == "install" && n == "--name" && p == "--policy" =>
        {
            let start_type = match options {
                [] => ServiceStartType::OnDemand,
                [flag] if flag == "--auto-start" => ServiceStartType::AutoStart,
                _ => return Err(usage),
            };
            install(name.to_str().ok_or(usage)?, Path::new(path), start_type)
        }
        [cmd, n, name] if cmd == "uninstall" && n == "--name" => {
            uninstall(name.to_str().ok_or(usage)?)
        }
        _ => Err(usage),
    }
}
