//! Registration of the service and its event log source. The MSI does the
//! same at install time (phase 6); these commands serve development and
//! manual installs.

use crate::app::{DATA_DIR_SDDL, Paths};
use crate::win;
use anyhow::{Context, Result, bail};
use onlyclean_ipc::SERVICE_NAME;
use std::ffi::OsString;
use std::time::Duration;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

const DISPLAY_NAME: &str = "OnlyClean";
const DESCRIPTION: &str = "Pulisce file temporanei e cache di Windows all'avvio, all'accesso degli utenti o a intervalli.";
const EVENT_SOURCE_KEY: &str = r"SYSTEM\CurrentControlSet\Services\EventLog\Application\OnlyClean";
/// Generic message file shipped with .NET Framework 4: every event id is "%1".
const EVENT_MESSAGE_FILE: &str =
    r"%SystemRoot%\Microsoft.NET\Framework64\v4.0.30319\EventLogMessages.dll";

pub fn install() -> Result<()> {
    if !onlyclean_engine::fsx::is_elevated() {
        bail!("serve un prompt dei comandi aperto come amministratore");
    }
    let exe = std::env::current_exe()?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.clone(),
        launch_arguments: vec![],
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    };
    let service = manager
        .create_service(
            &info,
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .context("creazione del servizio (è già installato?)")?;
    service.set_description(DESCRIPTION)?;
    let restart = |secs| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(secs),
    };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![
            restart(60),
            restart(300),
            ServiceAction {
                action_type: ServiceActionType::None,
                delay: Duration::ZERO,
            },
        ]),
    })?;

    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .create_subkey(EVENT_SOURCE_KEY)?
        .0;
    key.set_raw_value(
        "EventMessageFile",
        &winreg::RegValue {
            bytes: EVENT_MESSAGE_FILE
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>()
                .into(),
            vtype: winreg::enums::RegType::REG_EXPAND_SZ,
        },
    )?;
    key.set_value("TypesSupported", &7u32)?;

    let dir = Paths::default_dir();
    std::fs::create_dir_all(&dir)?;
    win::set_protected_dacl(&dir, DATA_DIR_SDDL).context("permessi della cartella dati")?;

    service.start::<&str>(&[]).context("avvio del servizio")?;
    println!(
        "Servizio {SERVICE_NAME} installato e avviato ({}).",
        exe.display()
    );
    println!("Dati e configurazione: {}", dir.display());
    Ok(())
}

pub fn uninstall() -> Result<()> {
    if !onlyclean_engine::fsx::is_elevated() {
        bail!("serve un prompt dei comandi aperto come amministratore");
    }
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .context("il servizio non è installato")?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        let _ = service.stop();
        for _ in 0..30 {
            if service.query_status()?.current_state == ServiceState::Stopped {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    service.delete()?;
    let _ =
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).delete_subkey(EVENT_SOURCE_KEY);
    println!(
        "Servizio {SERVICE_NAME} rimosso. La cartella {} è stata lasciata (configurazione e storico).",
        Paths::default_dir().display()
    );
    Ok(())
}
