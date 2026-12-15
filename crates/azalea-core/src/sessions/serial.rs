//! Serial consoles: a USB-serial adapter or COM port as a terminal (routers,
//! switches, Raspberry Pi, ESP32, UPSes). The host's address is the device
//! and its port the baud rate; line settings live in `HostOptions::serial`.

use crate::models::SerialSettings;

/// A port the system knows about: (device, description).
pub fn list_ports() -> Vec<(String, String)> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let mut out: Vec<(String, String)> = serialport::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let desc = match p.port_type {
                    serialport::SerialPortType::UsbPort(u) => {
                        let name = [u.manufacturer, u.product]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" ");
                        if name.is_empty() {
                            format!("USB {:04x}:{:04x}", u.vid, u.pid)
                        } else {
                            name
                        }
                    }
                    serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
                    serialport::SerialPortType::PciPort => "PCI".into(),
                    serialport::SerialPortType::Unknown => String::new(),
                };
                (p.port_name, desc)
            })
            // macOS lists every port twice (tty.* and cu.*): cu.* is the one
            // to open for an outgoing connection.
            .filter(|(name, _)| !name.starts_with("/dev/tty.") || cfg!(not(target_os = "macos")))
            .collect();
        out.sort();
        out.dedup();
        out
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Vec::new()
    }
}

/// Plain words for the usual failures.
pub fn explain_open_error(device: &str, err: &str) -> String {
    let lower = err.to_lowercase();
    if lower.contains("permission denied") {
        if cfg!(target_os = "linux") {
            return format!(
                "No permission to open {device}. Add yourself to the dialout group (sudo usermod -aG dialout $USER), then log out and back in."
            );
        }
        return format!("No permission to open {device}.");
    }
    if lower.contains("no such file")
        || lower.contains("not found")
        || lower.contains("cannot find")
    {
        return format!(
            "{device} isn't there. Is the cable plugged in? Pick the port from the list."
        );
    }
    if lower.contains("busy") || lower.contains("access is denied") {
        return format!(
            "{device} is in use by another program (screen, minicom, the Arduino IDE?)."
        );
    }
    format!("Couldn't open {device}: {err}")
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn open(
    device: &str,
    baud: u32,
    s: &SerialSettings,
) -> Result<Box<dyn serialport::SerialPort>, String> {
    use serialport::{DataBits, FlowControl, Parity, StopBits};
    serialport::new(device, baud)
        .data_bits(match s.data_bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        })
        .parity(match s.parity.as_str() {
            "even" => Parity::Even,
            "odd" => Parity::Odd,
            _ => Parity::None,
        })
        .stop_bits(if s.stop_bits == 2 {
            StopBits::Two
        } else {
            StopBits::One
        })
        .flow_control(match s.flow.as_str() {
            "hardware" => FlowControl::Hardware,
            "software" => FlowControl::Software,
            _ => FlowControl::None,
        })
        .timeout(std::time::Duration::from_millis(50))
        .open()
        .map_err(|e| explain_open_error(device, &e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_settings() {
        let s = SerialSettings::parse_short("7e1", "hardware").unwrap();
        assert_eq!(
            (s.data_bits, s.parity.as_str(), s.stop_bits),
            (7, "even", 1)
        );
        assert_eq!(s.short(), "7E1");
        assert!(SerialSettings::parse_short("9N1", "none").is_none());
        assert!(SerialSettings::parse_short("8X1", "none").is_none());
        assert_eq!(SerialSettings::default().short(), "8N1");
    }

    #[test]
    fn errors_say_what_to_do() {
        assert!(
            explain_open_error("/dev/ttyUSB0", "Permission denied").contains("dialout")
                || !cfg!(target_os = "linux")
        );
        assert!(
            explain_open_error("/dev/ttyUSB9", "No such file or directory").contains("plugged")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn talks_to_a_pty() {
        // A pseudo-terminal stands in for a USB adapter.
        use std::io::{Read, Write};
        let master = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/ptmx");
        let Ok(mut master) = master else { return };
        use std::os::fd::AsRawFd;
        let fd = master.as_raw_fd();
        unsafe {
            if libc_grantpt(fd) != 0 || libc_unlockpt(fd) != 0 {
                return;
            }
        }
        let mut buf = [0i8; 128];
        let name = unsafe {
            if libc_ptsname_r(fd, buf.as_mut_ptr(), buf.len()) != 0 {
                return;
            }
            std::ffi::CStr::from_ptr(buf.as_ptr())
                .to_string_lossy()
                .to_string()
        };
        let mut port = open(&name, 115_200, &SerialSettings::default()).unwrap();
        port.write_all(b"hello").unwrap();
        let mut got = [0u8; 5];
        master.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        master.write_all(b"world").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let mut back = [0u8; 5];
        port.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"world");
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        #[link_name = "grantpt"]
        fn libc_grantpt(fd: i32) -> i32;
        #[link_name = "unlockpt"]
        fn libc_unlockpt(fd: i32) -> i32;
        #[link_name = "ptsname_r"]
        fn libc_ptsname_r(fd: i32, buf: *mut i8, len: usize) -> i32;
    }
}
