//! Restart one device that Windows shows with a fault ("重启这个设备" in the table of problem devices):
//! Windows stops it and starts it again, as if it had been unplugged and plugged in.
//!
//! Why: the USB 3 side of a board's ASMedia hub stood at code 43 after a full power-off, and one restart
//! of the device, with nothing plugged into it, cleared it at once (13900KS, 2027-01-01). Until then RigWise
//! only sent people to the driver page, which has nothing for such a case.
//!
//! Done with the two calls Microsoft's guide names for it ("Porting code from SetupApi to CfgMgr32", Restart
//! device) and not with `pnputil /restart-device`: pnputil ends with exit code 0 even when Windows refused
//! (no rights, a device that doesn't exist; Windows 11 26300, 2027-01-01) and only says so in translated text.

use crate::system::{self, ProblemDevice};
use crate::util::log;
use serde::Serialize;
use std::time::Duration;
use windows::Win32::Devices::DeviceAndDriverInstallation as di;

/// The faults a fresh start can clear: the device or its driver didn't start (10, 31, 37) or gave up
/// later (43). The others need a driver, a setting or a restart of the PC.
const MAY_HELP: [u32; 4] = [10, 31, 37, 43];

/// Device classes that may be restarted. Anything on the USB bus may be as well. Never graphics cards (the
/// picture goes, and after a driver installation code 43 asks for a restart of the PC), storage controllers,
/// disks and volumes, processors, firmware, security chips and the board's own system devices.
const CLASSES: [&str; 14] =
    ["USB", "USBDevice", "HIDClass", "Keyboard", "Mouse", "Net", "Bluetooth", "MEDIA", "Camera", "Image", "Biometric", "SmartCardReader", "Ports", "WPD"];

fn rule(code: u32, hardware_id: &str, instance: &str, class: &str, in_use: bool) -> bool {
    MAY_HELP.contains(&code)
        && !in_use
        // never answered when it was plugged in: plugging it in again does more, and the row says so
        && !system::usb_link_failure(hardware_id)
        && (instance.to_ascii_uppercase().starts_with(r"USB\") || CLASSES.iter().any(|c| class.eq_ignore_ascii_case(c)))
}

/// Whether the button is offered for a problem device. A device with anything below it isn't: what hangs on
/// it (a keyboard, a drive) would be stopped as well.
pub(crate) fn offered(code: u32, hardware_id: &str, instance: &str) -> bool {
    system::devnode(instance).is_some_and(|n| rule(code, hardware_id, instance, &system::node_text(n, di::CM_DRP_CLASS), has_child(n)))
}

fn has_child(n: u32) -> bool {
    let mut kid = 0u32;
    // only Windows' plain "there is none" counts as none
    unsafe { di::CM_Get_Child(&mut kid, n, 0) != di::CR_NO_SUCH_DEVNODE }
}

#[derive(Debug, PartialEq)]
enum Failed {
    Gone,
    InUse,
    /// stopped, but not started again
    Stopped(u32),
    Refused(u32),
}

/// Stop the device and start it again. Windows asks everything that uses it first, and one no ends it.
fn cycle(instance: &str) -> Result<(), Failed> {
    let n = system::devnode(instance).ok_or(Failed::Gone)?;
    let mut veto = di::PNP_VETO_TYPE(0);
    let mut by = [0u16; 260];
    // NO_RESTART: it starts when this function says so; UI_NOT_OK: the page says what stood in the way
    let r = unsafe { di::CM_Query_And_Remove_SubTreeW(n, Some(&mut veto), Some(&mut by), di::CM_REMOVE_NO_RESTART | di::CM_REMOVE_UI_NOT_OK) };
    if r == di::CR_REMOVE_VETOED {
        log(&format!("restart device: refused by Windows, veto type {}", veto.0));
        return Err(Failed::InUse);
    }
    if r != di::CR_SUCCESS {
        return Err(Failed::Refused(r.0));
    }
    let mut last = di::CR_SUCCESS;
    for _ in 0..3 {
        last = unsafe { di::CM_Setup_DevNode(n, di::CM_SETUP_DEVNODE_READY) };
        if last == di::CR_SUCCESS {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(Failed::Stopped(last.0))
}

/// What Windows says of a connected device: its problem code and whether it runs.
fn state(instance: &str) -> Option<(u32, bool)> {
    let (mut status, mut problem) = (di::CM_DEVNODE_STATUS_FLAGS(0), di::CM_PROB(0));
    let r = unsafe { di::CM_Get_DevNode_Status(&mut status, &mut problem, system::devnode(instance)?, 0) };
    (r == di::CR_SUCCESS).then_some((problem.0, status.0 & di::DN_STARTED.0 != 0))
}

/// How often the device is looked at after the restart, a second apart, and how many good looks in a row
/// count: a device can start and report its fault a moment later.
const LOOKS: u32 = 12;
const GOOD: u32 = 4;

/// The last answer after the restart, as soon as the device has worked for some seconds.
fn settled(read: &mut dyn FnMut() -> Option<(u32, bool)>, wait: &dyn Fn()) -> Option<(u32, bool)> {
    let (mut last, mut good) = (None, 0);
    for _ in 0..LOOKS {
        wait();
        last = read();
        good = if last == Some((0, true)) { good + 1 } else { 0 };
        if good == GOOD {
            break;
        }
    }
    last
}

#[derive(Serialize, Debug)]
pub struct Outcome {
    /// it works again; false: it was restarted, and `text` says what is left to try
    pub fixed: bool,
    pub text: String,
}

fn outcome(name: &str, usb: bool, now: Option<(u32, bool)>) -> Outcome {
    let text = match now {
        Some((0, true)) => tr!("{name} 重启后恢复正常了", name),
        Some((0, false)) => tr!("重启过了，但是设备还没启动好。过一分钟重新扫描一遍再看"),
        Some((code, _)) if usb => tr!("重启过了，问题还在（代码 {code}）。拔掉这个设备和插在它上面的东西，关机并断开电源半分钟，再开机看看。还不行，可能是设备、线或接口坏了。", code),
        Some((code, _)) => tr!("重启过了，问题还在（代码 {code}）。关机并断开电源半分钟，再开机看看。还不行，就去“驱动更新”页看看有没有新驱动。", code),
        None => tr!("重启以后，Windows 找不到这个设备了。拔下重插，或者重启电脑再看"),
    };
    Outcome { fixed: now == Some((0, true)), text }
}

fn why(f: &Failed) -> String {
    match f {
        Failed::Gone => tr!("Windows 现在找不到这个设备，没有重启它"),
        Failed::InUse => tr!("Windows 说这个设备正在用，没有重启它。关掉正在用它的程序再试一次"),
        Failed::Stopped(code) => tr!("设备停下以后没能再启动（错误 {code}）。请重启电脑，Windows 会重新启动它", code),
        Failed::Refused(code) => tr!("Windows 没有重启这个设备（错误 {code}）", code),
    }
}

/// Restart the problem device the page names. It is looked for again first: only a device that Windows still
/// shows with a fault, and that nothing hangs on, is ever touched.
pub fn restart(instance: &str) -> Result<Outcome, String> {
    let found = system::problem_devices(&system::wmi()?)?.into_iter().find(|p| p.instance.eq_ignore_ascii_case(instance));
    let Some(ProblemDevice { name, code, hardware_id, can_restart, .. }) = found else {
        return Ok(Outcome { fixed: true, text: tr!("Windows 现在没有说这个设备有问题，没有重启它") });
    };
    if !can_restart {
        return Err(tr!("这个设备现在不能单独重启：它上面连着别的设备，或者问题已经变了。重新扫描一遍再看"));
    }
    // the hardware id, not the instance id: that one can hold a serial number
    log(&format!("restart device {hardware_id} (code {code})"));
    let (tx, rx) = std::sync::mpsc::channel();
    let id = instance.to_string();
    // a driver that hangs would keep the call for ever
    std::thread::spawn(move || tx.send(cycle(&id)));
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(())) => {}
        Ok(Err(f)) => {
            log(&format!("restart device {hardware_id}: {f:?}"));
            return Err(why(&f));
        }
        Err(_) => {
            log(&format!("restart device {hardware_id}: no answer within a minute"));
            return Err(tr!("等了一分钟，Windows 还没有重启好这个设备。请重启电脑"));
        }
    }
    let now = settled(&mut || state(instance), &|| std::thread::sleep(Duration::from_secs(1)));
    log(&format!("restart device {hardware_id}: now {now:?} (code, started)"));
    Ok(outcome(&name, instance.to_ascii_uppercase().starts_with(r"USB\"), now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_devices_a_restart_can_help() {
        // the board's hub on the 13900KS, with nothing in its ports
        let (hw, id) = (r"USB\VID_174C&PID_3074&REV_0001", r"USB\VID_174C&PID_3074\5&1&0&24");
        assert!(rule(43, hw, id, "USB", false));
        assert!(!rule(43, hw, id, "USB", true), "something hangs on it");
        for code in [10, 31, 37] {
            assert!(rule(code, hw, id, "USB", false), "{code}");
        }
        // no driver, a restart of the PC, a broken registry entry, switched off, ejected
        for code in [0, 1, 12, 14, 18, 19, 21, 22, 24, 28, 32, 38, 39, 45, 47, 48, 52] {
            assert!(!rule(code, hw, id, "USB", false), "{code}");
        }
        assert!(!rule(43, r"USB\PORT_RESET_FAILURE", r"USB\VID_0000&PID_0001\5&1&0&21", "USB", false), "plug it in again");
        // by class: a Wi-Fi card, a sound device; never graphics, storage, the board
        for class in ["Net", "MEDIA", "bluetooth"] {
            assert!(rule(10, r"PCI\VEN_8086", r"PCI\VEN_8086&DEV_2725\3", class, false), "{class}");
        }
        for class in ["Display", "SCSIAdapter", "HDC", "DiskDrive", "Volume", "System", "Processor", "Firmware", "SecurityDevices", "Computer", ""] {
            assert!(!rule(43, r"PCI\VEN_8086", r"PCI\VEN_8086&DEV_2725\3", class, false), "{class}");
        }
    }

    #[test]
    fn a_device_counts_as_working_only_after_some_seconds() {
        let run = |answers: &[Option<(u32, bool)>]| {
            let mut i = 0;
            let r = settled(&mut || { i += 1; answers[(i - 1).min(answers.len() - 1)] }, &|| {});
            (r, i)
        };
        let (ok, bad) = (Some((0, true)), Some((43, true)));
        assert_eq!(run(&[ok]), (ok, 4));
        // starts, fails again a moment later, and stays so
        assert_eq!(run(&[ok, ok, ok, bad]), (bad, 12));
        // slow to start
        assert_eq!(run(&[Some((0, false)), None, bad, ok]), (ok, 7));
        // never there again
        assert_eq!(run(&[None]), (None, 12));
    }

    #[test]
    fn the_result_never_claims_more_than_windows_says() {
        assert!(outcome("X", true, Some((0, true))).fixed);
        for now in [Some((0, false)), Some((43, true)), Some((10, false)), None] {
            let o = outcome("X", true, now);
            assert!(!o.fixed && !o.text.contains("恢复正常"), "{now:?} {}", o.text);
        }
        assert!(outcome("X", true, Some((43, false))).text.contains("代码 43"));
        assert_ne!(outcome("X", true, Some((43, false))).text, outcome("X", false, Some((43, false))).text);
    }

    /// Nothing is restarted: what the button would say of every problem device here, and a device that isn't one.
    /// cargo test --lib live_restart_offers -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_restart_offers() {
        for p in system::problem_devices(&system::wmi().unwrap()).unwrap() {
            println!("{} code {} can_restart {}", p.name, p.code, p.can_restart);
        }
        assert!(restart(r"USB\VID_0000&PID_0000\NOPE").unwrap().fixed);
        assert_eq!(cycle(r"USB\VID_0000&PID_0000\NOPE"), Err(Failed::Gone));
    }

    /// Really restarts the one device whose hardware id starts with RIGWISE_RESTART_DEVICE, if nothing hangs on
    /// it. Elevated, and only with the OK of the PC's owner; does nothing without the variable.
    /// cargo test --lib live_restart_device -- --ignored --exact --nocapture
    #[test]
    #[ignore]
    fn live_restart_device() {
        let Ok(want) = std::env::var("RIGWISE_RESTART_DEVICE") else { return println!("RIGWISE_RESTART_DEVICE isn't set") };
        let all = system::all_devices();
        let hit: Vec<_> = all.iter().filter(|d| !want.is_empty() && d.id.to_uppercase().starts_with(&want.to_uppercase())).collect();
        assert_eq!(hit.len(), 1, "one device exactly");
        let id = &hit[0].id;
        let n = system::devnode(id).unwrap();
        assert!(rule(43, "", id, &system::node_text(n, di::CM_DRP_CLASS), has_child(n)), "{} may not be restarted", hit[0].name);
        let arrived = || system::node_time(system::devnode(id).unwrap_or(0), &windows::Win32::Devices::Properties::DEVPKEY_Device_LastArrivalDate);
        println!("{}: {:?}, arrived {:?}", hit[0].name, state(id), arrived());
        println!("cycle: {:?}", cycle(id));
        println!("after: {:?}, arrived {:?}", settled(&mut || state(id), &|| std::thread::sleep(Duration::from_secs(1))), arrived());
    }
}
