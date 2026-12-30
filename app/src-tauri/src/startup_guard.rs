//! A start of RigWise that ended in a blue screen or a freeze must not go the same way again.
//!
//! A small file stands in the data folder from before anything is read until two minutes after the
//! window came up, with the steps begun so far. If it is still there at the next start and Windows
//! went down unexpectedly meanwhile, RigWise opens without reading hardware and without scanning,
//! says what happened, and goes on only when the user asks for it. When the PC went down in such a
//! start as well, RigWise asks before it opens anything. A program that only crashed or was ended is
//! no reason: Windows kept running then.
//!
//! This says nothing about which step was at fault: damaged kernel memory often shows seconds later,
//! in another driver.

use crate::util;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long after the window came up a crash still counts as one of this start.
const WINDOW: Duration = Duration::from_secs(120);

/// The installed app and a development build have single-instance locks, and so files, of their own.
fn file(name: &str, ext: &str) -> PathBuf {
    util::data_dir().join(format!("{name}{}.{ext}", if cfg!(debug_assertions) { "-dev" } else { "" }))
}

fn marker() -> PathBuf {
    file("startup-pending", "txt")
}

fn held_file() -> PathBuf {
    file("startup-held", "json")
}

/// Why this start reads nothing by itself. Kept until the user says to go on.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Held {
    /// when Windows recorded the restart, local time ("" = not known)
    when: String,
    /// the blue screen's stop code, "0x139 KERNEL_SECURITY_CHECK_FAILURE" ("" = a freeze, a power cut)
    stop: String,
    /// Windows' records couldn't be read: whether it went down isn't known
    unsure: bool,
    /// the RigWise that was started then
    version: String,
    /// the steps it had begun, in order (`step_name`)
    steps: Vec<String>,
    /// that start had already read nothing
    again: bool,
    /// not after a crash: started with --safe-mode
    manual: bool,
}

/// What a start left behind.
#[derive(Debug, Default, PartialEq)]
struct Mark {
    boot: Option<i64>,
    since: Option<i64>,
    version: String,
    held: bool,
    steps: Vec<String>,
}

/// Lines a power cut left half written or full of zeros are passed over.
fn parse(text: &str) -> Mark {
    let mut m = Mark::default();
    for (k, v) in text.lines().filter_map(|l| l.trim().split_once('=')) {
        match k {
            "boot" => m.boot = v.parse().ok(),
            "since" => m.since = v.parse().ok(),
            "version" => m.version = v.into(),
            "held" => m.held = v == "1",
            "step" => m.steps.push(v.into()),
            _ => {}
        }
    }
    m
}

/// What Windows recorded after that start.
enum Down {
    No,
    /// local time and stop code of the first unexpected restart
    Yes(String, String),
    Unread,
}

fn went_down(since: i64) -> Down {
    let Some(t) = chrono::DateTime::from_timestamp(since, 0) else { return Down::Unread };
    let q = format!(
        "/q:*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and TimeCreated[@SystemTime>='{}']]]",
        t.format("%Y-%m-%dT%H:%M:%S.000Z")
    );
    match util::events("System", &q, 50) {
        Ok(xml) => match crate::hw::first_unclean(&xml) {
            Some(_) if ran_on(since, crate::ring0::last_alive_after(t).map(|a| a.timestamp())) => Down::No,
            Some((when, stop)) => Down::Yes(when, stop),
            None => Down::No,
        },
        Err(_) => Down::Unread,
    }
}

/// Windows was still alive long after that start: RigWise had been ended within its first two minutes, and
/// the crash is no matter of that start any more.
fn ran_on(since: i64, alive: Option<i64>) -> bool {
    alive.is_some_and(|a| a - since > 10 * 60)
}

/// None = nothing wrong with that start.
fn judge(m: Mark, boot: i64, look: impl FnOnce(i64) -> Down) -> Option<Held> {
    // Windows is still running since then: the program was ended, or crashed by itself
    if crate::ring0::same_session(m.boot, m.since, boot) {
        return None;
    }
    let (when, stop, unsure) = match m.since.map_or(Down::Unread, look) {
        Down::No => return None,
        Down::Yes(when, stop) => (when, stop, false),
        Down::Unread => (String::new(), String::new(), true),
    };
    Some(Held { when, stop, unsure, version: m.version, steps: m.steps, again: m.held, manual: false })
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);
static HOLDING: AtomicBool = AtomicBool::new(false);

/// Nothing may read hardware by itself now.
pub fn holding() -> bool {
    HOLDING.load(Ordering::SeqCst)
}

/// Run under the instance lock, before UAC and before anything is opened. `manual`: --safe-mode.
/// true = the user wants RigWise closed again.
pub fn recover(manual: bool) -> bool {
    let mut held = std::fs::read(held_file()).ok().map(|b| serde_json::from_slice::<Held>(&b).unwrap_or(Held { unsure: true, ..Default::default() }));
    let mut fresh = false;
    if let Ok(b) = std::fs::read(marker()) {
        if let Some(h) = judge(parse(&String::from_utf8_lossy(&b)), crate::ring0::boot_time(), went_down) {
            util::log(&format!("startup guard: the last start ended with an unexpected restart ({h:?})"));
            (held, fresh) = (Some(h), true);
        }
    }
    if manual && held.is_none() {
        (held, fresh) = (Some(Held { manual: true, ..Default::default() }), true);
    }
    let kept = match (&held, fresh) {
        (Some(h), true) => util::write_atomic(&held_file(), serde_json::to_vec_pretty(h).unwrap_or_default()).inspect_err(|e| util::log(&format!("startup guard: {e}"))).is_ok(),
        _ => true,
    };
    // the elevated copy that UAC may start now finds the reason in the held file, else still here
    if kept {
        let _ = std::fs::remove_file(marker());
    }
    let ask = fresh && held.as_ref().is_some_and(|h| h.again);
    HOLDING.store(held.is_some(), Ordering::SeqCst);
    if held.is_some() && !fresh {
        util::log("startup guard: still reading nothing by itself (the user hasn't said to go on)");
    }
    let what = held.as_ref().map(|h| [h.stop.as_str(), h.when.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = held;
    ask && !open_anyway(&what)
}

/// The PC went down although RigWise read nothing: what is left is its window. Asked before that opens.
fn open_anyway(what: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO, MessageBoxW};
    use windows::core::HSTRING;
    // a hidden test run of a debug build shows nothing on the screen
    if cfg!(debug_assertions) && std::env::var_os("RIGWISE_DEBUG_HIDDEN").is_some() {
        return true;
    }
    let text = tr!("上次打开机灵时，它没有读取硬件，也没有扫描，电脑还是没有正常关机（{what}）。所以原因多半不是机灵读取硬件。\n\n现在还要打开机灵吗？", what);
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(tr!("机灵 RigWise")), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES }
}

/// The steps begun by the start that is being watched, and a number that tells it from a later one.
struct Watched {
    turn: u64,
    steps: Vec<&'static str>,
}

static WATCHED: Mutex<Option<Watched>> = Mutex::new(None);

/// Only the copy that keeps the instance lock after UAC, before it starts any thread. A data folder
/// that can't be written to doesn't keep RigWise from opening: that may be what it is needed for.
pub fn arm() {
    let mut w = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let text = format!(
        "version={}\nboot={}\nsince={}\nheld={}\n",
        env!("CARGO_PKG_VERSION"),
        crate::ring0::boot_time(),
        chrono::Utc::now().timestamp(),
        holding() as u8
    );
    if let Err(e) = util::write_atomic(&marker(), text) {
        return util::log(&format!("startup guard: {e}"));
    }
    let turn = w.as_ref().map_or(1, |w| w.turn + 1);
    *w = Some(Watched { turn, steps: vec![] });
}

/// A step that opens drivers or asks hardware begins. On disk before it runs, once per step.
pub fn step(id: &'static str) {
    use std::io::Write;
    let mut w = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = w.as_mut().filter(|w| !w.steps.contains(&id)) else { return };
    w.steps.push(id);
    let done = std::fs::OpenOptions::new().append(true).open(marker()).and_then(|mut f| {
        f.write_all(format!("step={id}\n").as_bytes())?;
        f.sync_data()
    });
    if let Err(e) = done {
        util::log(&format!("startup guard: {e}"));
    }
}

fn step_name(id: &str) -> Option<String> {
    Some(match id {
        "counters" => tr!("Windows 性能计数器"),
        "pawnio" => tr!("底层读取（PawnIO）"),
        "laptop_fans" => tr!("笔记本风扇"),
        "nvidia" => tr!("NVIDIA 显卡读数"),
        "amd" => tr!("AMD 显卡读数"),
        "intel" => tr!("Intel 显卡读数"),
        "disk_temps" => tr!("硬盘温度"),
        "disk_health" => tr!("硬盘健康检查"),
        "hardware" => tr!("硬件信息"),
        "drivers" => tr!("驱动扫描"),
        _ => return None,
    })
}

/// The window is up: from now on the clock runs.
pub fn window_up() {
    let Some(turn) = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|w| w.turn) else { return };
    std::thread::spawn(move || {
        std::thread::sleep(WINDOW);
        end(Some(turn));
    });
}

/// RigWise quits, or hands over to its elevated copy, which watches its own start.
pub fn finish() {
    end(None);
}

fn end(turn: Option<u64>) {
    let mut w = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    if w.as_ref().is_none_or(|w| turn.is_some_and(|t| t != w.turn)) {
        return;
    }
    *w = None;
    if let Err(e) = std::fs::remove_file(marker()) {
        util::log(&format!("startup guard: {e}"));
    }
}

/// For the page: why nothing is read, the steps by name. None = a normal start.
pub fn held() -> Option<Held> {
    let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    h.steps = h.steps.iter().filter_map(|s| step_name(s)).collect();
    Some(h)
}

/// The user said to go on. This is a start like any other, so it is watched like one.
pub fn go_on() {
    if let Err(e) = std::fs::remove_file(held_file()) {
        util::log(&format!("startup guard: {e}"));
    }
    *HELD.lock().unwrap_or_else(|e| e.into_inner()) = None;
    HOLDING.store(false, Ordering::SeqCst);
    util::log("startup guard: the user said to go on, reading and scanning as usual");
    arm();
    window_up();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pc_that_went_down_holds_the_next_start_back() {
        let text = "version=1.2.3\nboot=1000\nsince=1100\nheld=0\nstep=counters\nstep=disk_temps\nste";
        let m = || parse(text);
        assert_eq!(m().steps, ["counters", "disk_temps"]);
        let yes = |_| Down::Yes("T".into(), "0x139 X".into());
        // the same Windows session: the program was ended or crashed, whatever the records say
        assert_eq!(judge(m(), 1001, yes), None);
        // another one, after an orderly shutdown
        assert_eq!(judge(m(), 5000, |_| Down::No), None);
        // Windows went down: looked for from the moment of that start on
        let h = judge(m(), 5000, |t| {
            assert_eq!(t, 1100);
            yes(t)
        })
        .unwrap();
        assert_eq!((h.when.as_str(), h.stop.as_str(), h.unsure, h.again, h.version.as_str(), h.steps.len()), ("T", "0x139 X", false, false, "1.2.3", 2));
        // two sessions that began within the tolerance of the clock
        assert!(judge(m(), 1105, yes).is_some());
        // the records can't be read, or the file came back full of zeros: not taken for a good end
        assert!(judge(m(), 5000, |_| Down::Unread).unwrap().unsure);
        assert!(judge(parse("\0\0\0\0\0\0"), 5000, |_| Down::No).unwrap().unsure);
        assert!(judge(parse(&text.replace("held=0", "held=1")), 5000, yes).unwrap().again);
    }

    #[test]
    fn a_crash_days_later_is_not_that_starts() {
        assert!(ran_on(1000, Some(1000 + 86_400)));
        for alive in [None, Some(900), Some(1100), Some(1600)] {
            assert!(!ran_on(1000, alive), "{alive:?}");
        }
    }

    #[test]
    fn the_steps_marked_in_the_code_have_names() {
        let mut n = 0;
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap().flatten() {
            for part in std::fs::read_to_string(f.path()).unwrap_or_default().split("startup_guard::step(\"").skip(1) {
                let id = part.split('"').next().unwrap();
                assert!(step_name(id).is_some(), "{id}");
                n += 1;
            }
        }
        assert!(n >= 10, "{n}");
    }

    /// Nothing is held back in a test run, and nothing written.
    #[test]
    fn unwatched_steps_write_nothing() {
        step("counters");
        assert!(!holding() && WATCHED.lock().unwrap().is_none());
    }
}
