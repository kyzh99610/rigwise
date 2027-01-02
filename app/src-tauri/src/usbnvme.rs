//! The NVMe SSD inside a USB enclosure, asked directly: who it is and how it is, without smartmontools.
//!
//! Windows knows such a drive only by the enclosure's name. ASMedia's ASM2362 / ASM2364 bridges pass two
//! of NVMe's reading commands on when they come in a SCSI command of ASMedia's own (E6h); smartmontools
//! found that out and asks the same way ("sntasmedia"). Only the two questions of `Question` can be asked,
//! and only bridges named in `ASM236X`: what another maker's bridge does with E6h isn't known.
//! Needs administrator rights, because Windows passes SCSI commands on only for a handle that may write.
//! Nothing is ever written.

use serde_json::Value;

/// Vendor and product id of the USB devices that answer: smartmontools' drivedb.h, every entry for
/// "sntasmedia" (read 2027-01-02) but a TEAMGROUP stick, which gives "limited info only".
const ASM236X: &[(u16, u16)] = &[
    (0x0411, 0x039D), // Buffalo SSD-PSTA/N
    (0x04E8, 0x4001), // Samsung T7
    (0x04E8, 0x61FB), // Samsung T7 Shield
    (0x04E8, 0x61FD), // Samsung T9
    (0x0781, 0x55AE), // SanDisk Extreme
    (0x0B05, 0x1932), // ROG Strix Arion, the one this was tried on
    (0x0BC2, 0xAA1A), // Seagate FireCuda Gaming SSD
    (0x1058, 0x266E), // WD Elements SE SSD
    (0x174C, 0x2362), // enclosures that kept ASMedia's own ids
    (0x174C, 0x2364),
];

/// what the bridge may take for one answer
const SECS: u32 = 10;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Question {
    /// NVMe "identify controller"
    Who,
    /// NVMe "get log page" 02h, the health log
    Health,
}

impl Question {
    fn len(self) -> usize {
        match self {
            Question::Who => 4096,
            Question::Health => 512,
        }
    }

    /// E6h, the NVMe command, and the parts of its dword 10: byte 3 holds the lowest 8 bits, 6 and 7 the
    /// upper 16.
    fn cdb(self) -> [u8; 16] {
        let mut c = [0u8; 16];
        c[0] = 0xE6;
        match self {
            Question::Who => (c[1], c[3]) = (0x06, 1),
            // page 2, and the answer's length in dwords less one
            Question::Health => (c[1], c[3], c[7]) = (0x02, 0x02, (self.len() / 4 - 1) as u8),
        }
        c
    }
}

// SCSI_PASS_THROUGH on 64-bit Windows, then 32 bytes of sense data, then the answer
const HEAD: usize = 56;
const SENSE: usize = 32;
const ANSWER: usize = HEAD + SENSE;

fn request(q: Question) -> Vec<u8> {
    let mut b = vec![0u8; ANSWER + q.len()];
    let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
    put(0, &(HEAD as u16).to_le_bytes()); // Length
    put(6, &[16, SENSE as u8, 1]); // CdbLength, SenseInfoLength, DataIn = SCSI_IOCTL_DATA_IN
    put(12, &(q.len() as u32).to_le_bytes()); // DataTransferLength
    put(16, &SECS.to_le_bytes()); // TimeOutValue
    put(24, &(ANSWER as u64).to_le_bytes()); // DataBufferOffset
    put(32, &(HEAD as u32).to_le_bytes()); // SenseInfoOffset
    put(36, &q.cdb());
    b
}

/// The drive's answer in what Windows gave back. None: the bridge refused, or sent less than asked for.
fn answer(q: Question, b: &[u8]) -> Option<&[u8]> {
    let status = *b.get(2)?;
    let sent = u32::from_le_bytes(b.get(12..16)?.try_into().ok()?) as usize;
    if status != 0 || sent < q.len() {
        return None;
    }
    b.get(ANSWER..ANSWER + q.len())
}

/// The device a disk hangs on ("USB\VID_0B05&PID_1932\…") is a bridge that answers.
fn answers(device: &str) -> bool {
    let id = device.to_ascii_uppercase();
    let hex = |s: Option<&str>| u16::from_str_radix(s?.get(..4)?, 16).ok();
    let Some((vid, pid)) = id.strip_prefix(r"USB\VID_").and_then(|r| r.split_once("&PID_")) else { return false };
    vid.len() == 4 && hex(Some(vid)).zip(hex(Some(pid))).is_some_and(|x| ASM236X.contains(&x))
}

/// Whether the drive in this enclosure can be asked, with administrator rights. Nothing is opened.
pub fn can_ask(index: i64) -> bool {
    crate::disk::instance_of(index).and_then(|i| crate::pcie::disk_parent(&i)).is_some_and(|d| answers(&d))
}

fn ask(index: i64, q: Question) -> Option<Vec<u8>> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    const IOCTL_SCSI_PASS_THROUGH: u32 = 0x4D004;
    const SHARE_READ_WRITE: u32 = 3;
    let f = std::fs::OpenOptions::new().read(true).write(true).share_mode(SHARE_READ_WRITE).open(format!(r"\\.\PhysicalDrive{index}")).ok()?;
    let input = request(q);
    let mut out = vec![0u8; input.len()];
    let mut got = 0u32;
    unsafe { DeviceIoControl(HANDLE(f.as_raw_handle()), IOCTL_SCSI_PASS_THROUGH, Some(input.as_ptr() as *const _), input.len() as u32, Some(out.as_mut_ptr() as *mut _), out.len() as u32, Some(&mut got), None) }.ok()?;
    out.truncate(got as usize);
    answer(q, &out).map(<[u8]>::to_vec)
}

/// Model, serial number and firmware from identify-controller data, ASCII padded with spaces. None when it
/// names no model: an answer without one is no answer.
fn names(id: &[u8]) -> Option<[String; 3]> {
    let txt = |a: usize, b: usize| {
        let t = id.get(a..b)?.iter().map(|c| *c as char).collect::<String>();
        let t = t.trim_matches([' ', '\0']);
        t.chars().all(|c| c == ' ' || c.is_ascii_graphic()).then(|| t.to_string())
    };
    let model = txt(24, 64).filter(|m| !m.is_empty())?;
    Some([model, txt(4, 24).unwrap_or_default(), txt(64, 72).unwrap_or_default()])
}

/// A health log with a temperature in it (Kelvin, bytes 1 and 2). Every NVMe drive gives one, so a log
/// without comes from a bridge that didn't pass the question on.
fn plausible(log: &[u8]) -> bool {
    log.get(1..3).is_some_and(|k| (233..423).contains(&u16::from_le_bytes([k[0], k[1]])))
}

/// The model of the drive inside. None: no such enclosure, no administrator rights, or no answer.
pub fn model(index: i64) -> Option<String> {
    if !can_ask(index) {
        return None;
    }
    names(&ask(index, Question::Who)?).map(|n| n[0].clone())
}

/// The drive inside in the shape smartctl reports it: its names, and its health log when it gave one.
pub fn smart(index: i64) -> Option<Value> {
    if !can_ask(index) {
        return None;
    }
    let names = names(&ask(index, Question::Who)?)?;
    Some(shape(names, ask(index, Question::Health).filter(|l| plausible(l)).as_deref()))
}

fn shape([model, serial, firmware]: [String; 3], log: Option<&[u8]>) -> Value {
    let mut v = log.map(crate::disk::nvme_value).unwrap_or_else(|| serde_json::json!({}));
    v["model_name"] = model.into();
    v["serial_number"] = serial.into();
    v["firmware_version"] = firmware.into();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the two reading questions, as smartmontools' `sntasmedia_device::nvme_pass_through` lays them out.
    #[test]
    fn only_reads() {
        assert_eq!(Question::Who.cdb(), [0xE6, 6, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(Question::Health.cdb(), [0xE6, 2, 0, 2, 0, 0, 0, 0x7F, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn layout() {
        let b = request(Question::Health);
        assert_eq!(b.len(), 56 + 32 + 512);
        assert_eq!(b[..12], [56, 0, 0, 0, 0, 0, 16, 32, 1, 0, 0, 0]);
        assert_eq!(b[12..24], [0, 2, 0, 0, 10, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(b[24..36], [88, 0, 0, 0, 0, 0, 0, 0, 56, 0, 0, 0]);
        assert_eq!(b[36..52], Question::Health.cdb());
        assert!(b[52..].iter().all(|x| *x == 0));
    }

    #[test]
    fn a_refused_or_short_answer_is_none() {
        let mut b = request(Question::Health);
        b[88] = 7;
        assert_eq!(answer(Question::Health, &b).map(|a| (a.len(), a[0])), Some((512, 7)));
        assert_eq!(answer(Question::Health, &b[..599]), None);
        b[2] = 2; // CHECK CONDITION
        assert_eq!(answer(Question::Health, &b), None);
        (b[2], b[13]) = (0, 1); // 256 bytes sent
        assert_eq!(answer(Question::Health, &b), None);
        assert_eq!(answer(Question::Health, &[]), None);
    }

    #[test]
    fn only_known_bridges() {
        for d in [r"USB\VID_0B05&PID_1932\0123456789", r"usb\vid_174c&pid_2362\1", r"USB\VID_04E8&PID_61FD&MI_00\7&1&0&0000"] {
            assert!(answers(d), "{d}");
        }
        // a SATA bridge of ASMedia's, a JMicron one, no USB device, and broken ids
        for d in [r"USB\VID_174C&PID_55AA\1", r"USB\VID_152D&PID_0583\1", r"PCI\VEN_144D&DEV_A80A\1", r"USB\VID_0B05", r"USB\VID_0B05&PID_19", r"USB\VID_B05&PID_1932\1", ""] {
            assert!(!answers(d), "{d}");
        }
    }

    #[test]
    fn names_and_health() {
        let mut id = vec![0u8; 4096];
        id[4..24].copy_from_slice(b"S0MADEUP000000      ");
        id[24..64].copy_from_slice(format!("{:40}", "SAMSUNG MZVL22T0HBLB-00B00").as_bytes());
        id[64..72].copy_from_slice(b"GXB7801Q");
        let n = names(&id).unwrap();
        assert_eq!(n, ["SAMSUNG MZVL22T0HBLB-00B00", "S0MADEUP000000", "GXB7801Q"]);
        assert!(names(&[0u8; 4096]).is_none() && names(&[0xFFu8; 4096]).is_none() && names(&[]).is_none());

        let mut log = vec![0u8; 512];
        assert!(!plausible(&log) && !plausible(&[0xFFu8; 512]) && !plausible(&[]));
        log[1..3].copy_from_slice(&313u16.to_le_bytes());
        (log[3], log[4], log[128]) = (100, 10, 130);
        assert!(plausible(&log));
        let v = shape(n.clone(), Some(&log));
        assert_eq!((v["model_name"].as_str(), v["firmware_version"].as_str()), (Some("SAMSUNG MZVL22T0HBLB-00B00"), Some("GXB7801Q")));
        let h = &v["nvme_smart_health_information_log"];
        assert_eq!((h["temperature"].as_i64(), h["power_on_hours"].as_i64(), h["percentage_used"].as_i64()), (Some(40), Some(130), Some(0)));
        // no health log: only the names, so the page keeps what Windows said about its health
        let v = shape(n, None);
        assert!(v.get("nvme_smart_health_information_log").is_none() && v["serial_number"] == "S0MADEUP000000");
    }

    /// Elevated, with such an enclosure connected; the serial number isn't printed.
    #[test]
    #[ignore]
    fn live_enclosure() {
        for i in (0..16).filter(|i| can_ask(*i)) {
            let mut v = smart(i);
            if let Some(v) = &mut v {
                v["serial_number"] = "…".into();
            }
            println!("disk {i}: {v:#?}");
        }
    }
}
