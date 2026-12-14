//! What the machine looks like right now. Parsers are pure functions on command output; every
//! failure becomes `None` for that field and never an error.
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anvil_protocol::device::{Battery, DeviceSnapshot, Gpu, Thermal};

pub trait DeviceProbe: Send + Sync {
    fn snapshot(&self) -> DeviceSnapshot;
}

/// Returns a fixed snapshot; for tests and the daemon's `ANVIL_DEVICE_FAKE` hook.
pub struct FakeProbe(pub std::sync::Mutex<DeviceSnapshot>);

impl FakeProbe {
    pub fn new(snapshot: DeviceSnapshot) -> Self {
        Self(std::sync::Mutex::new(snapshot))
    }
    pub fn set(&self, snapshot: DeviceSnapshot) {
        *self.0.lock().expect("fake probe") = snapshot;
    }
}

impl DeviceProbe for FakeProbe {
    fn snapshot(&self) -> DeviceSnapshot {
        self.0.lock().expect("fake probe").clone()
    }
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs a command with a 2 s timeout and no stdin. `None` on any failure.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| tracing::debug!(program, "device probe command failed to start: {e}"))
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().ok()?;
                return status.success().then_some(out);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::debug!(program, "device probe command timed out");
                return None;
            }
        }
    }
}

/// `pmset -g batt`: `... 85%; discharging; 4:12 remaining ...`. No battery line gives `None`.
pub fn parse_pmset_batt(text: &str) -> Option<Battery> {
    let line = text.lines().find(|l| l.contains('%'))?;
    let pct_at = line.find('%')?;
    let digits: String = line[..pct_at]
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let percent: u8 = digits.parse().ok().filter(|p| *p <= 100)?;
    let lower = line.to_ascii_lowercase();
    let charging = !lower.contains("discharging");
    Some(Battery { percent, charging })
}

/// `pmset -g therm`: `CPU_Speed_Limit = 70` maps to a level. A successful run that prints no
/// limit but talks about thermal warnings means nothing is throttled. Empty output is unknown.
pub fn parse_pmset_therm(text: &str) -> Option<Thermal> {
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "CPU_Speed_Limit" {
            let limit: u32 = value.trim().parse().ok()?;
            return Some(match limit {
                100.. => Thermal::Nominal,
                80..=99 => Thermal::Fair,
                50..=79 => Thermal::Serious,
                _ => Thermal::Critical,
            });
        }
    }
    text.to_ascii_lowercase()
        .contains("thermal")
        .then_some(Thermal::Nominal)
}

/// `nvidia-smi --query-gpu=name,memory.total,memory.free --format=csv,noheader,nounits`
/// (first GPU, MiB).
pub fn parse_nvidia_smi(text: &str) -> Option<Gpu> {
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() != 3 || parts[0].is_empty() {
        return None;
    }
    Some(Gpu {
        name: parts[0].to_string(),
        vram_total_mb: parts[1].parse().ok()?,
        vram_free_mb: parts[2].parse().ok(),
        unified: false,
    })
}

/// Linux sysfs `capacity` and `status` files.
pub fn parse_sysfs_battery(capacity: &str, status: &str) -> Option<Battery> {
    let percent: u8 = capacity.trim().parse().ok().filter(|p| *p <= 100)?;
    let charging = match status.trim().to_ascii_lowercase().as_str() {
        "discharging" => false,
        "charging" | "full" | "not charging" => true,
        _ => return None,
    };
    Some(Battery { percent, charging })
}

/// Hottest sysfs zone, in millidegrees Celsius.
pub fn thermal_from_millidegrees(temps: &[i64]) -> Option<Thermal> {
    let hottest = temps.iter().copied().max()?;
    Some(match hottest {
        ..70_000 => Thermal::Nominal,
        70_000..80_000 => Thermal::Fair,
        80_000..90_000 => Thermal::Serious,
        _ => Thermal::Critical,
    })
}

/// PowerShell output `"<EstimatedChargeRemaining>,<BatteryStatus>"`; status 1 is discharging.
pub fn parse_windows_battery(text: &str) -> Option<Battery> {
    let (pct, status) = text
        .lines()
        .find(|l| !l.trim().is_empty())?
        .split_once(',')?;
    let percent: u8 = pct.trim().parse().ok().filter(|p| *p <= 100)?;
    let status: u32 = status.trim().parse().ok()?;
    Some(Battery {
        percent,
        charging: status != 1,
    })
}

/// Reads the real machine. RAM comes from `sysinfo`; the rest from OS commands and sysfs.
pub struct SystemProbe;

impl SystemProbe {
    fn battery() -> Option<Battery> {
        if cfg!(target_os = "macos") {
            return parse_pmset_batt(&run("pmset", &["-g", "batt"])?);
        }
        if cfg!(target_os = "linux") {
            let dir = std::fs::read_dir("/sys/class/power_supply").ok()?;
            for entry in dir.flatten() {
                if !entry.file_name().to_string_lossy().starts_with("BAT") {
                    continue;
                }
                let cap = std::fs::read_to_string(entry.path().join("capacity")).ok()?;
                let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
                return parse_sysfs_battery(&cap, &status);
            }
            return None;
        }
        if cfg!(windows) {
            let script = "Get-CimInstance Win32_Battery | ForEach-Object { \"$($_.EstimatedChargeRemaining),$($_.BatteryStatus)\" }";
            return parse_windows_battery(&run("powershell", &["-NoProfile", "-Command", script])?);
        }
        None
    }

    fn thermal() -> Option<Thermal> {
        if cfg!(target_os = "macos") {
            return parse_pmset_therm(&run("pmset", &["-g", "therm"])?);
        }
        if cfg!(target_os = "linux") {
            let temps: Vec<i64> = std::fs::read_dir("/sys/class/thermal")
                .ok()?
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
                .filter_map(|e| std::fs::read_to_string(e.path().join("temp")).ok())
                .filter_map(|t| t.trim().parse().ok())
                .collect();
            return thermal_from_millidegrees(&temps);
        }
        None
    }
}

impl DeviceProbe for SystemProbe {
    fn snapshot(&self) -> DeviceSnapshot {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let mib = |bytes: u64| bytes / (1024 * 1024);
        let ram_total_mb = Some(mib(sys.total_memory())).filter(|v| *v > 0);
        let ram_available_mb = ram_total_mb.map(|_| mib(sys.available_memory()));
        let mut gpu = run(
            "nvidia-smi",
            &[
                "--query-gpu=name,memory.total,memory.free",
                "--format=csv,noheader,nounits",
            ],
        )
        .and_then(|t| parse_nvidia_smi(&t));
        if gpu.is_none() && std::env::consts::OS == "macos" && std::env::consts::ARCH == "aarch64" {
            gpu = ram_total_mb.map(|total| Gpu {
                name: "Apple Silicon".into(),
                vram_total_mb: total,
                vram_free_mb: None,
                unified: true,
            });
        }
        DeviceSnapshot {
            ram_total_mb,
            ram_available_mb,
            gpu,
            battery: Self::battery(),
            thermal: Self::thermal(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pmset_batt_fixtures() {
        let discharging = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1234)\t85%; discharging; 4:12 remaining present: true\n";
        assert_eq!(
            parse_pmset_batt(discharging),
            Some(Battery {
                percent: 85,
                charging: false
            })
        );
        let charging = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(
            parse_pmset_batt(charging),
            Some(Battery {
                percent: 100,
                charging: true
            })
        );
        assert_eq!(parse_pmset_batt("Now drawing from 'AC Power'\n"), None);
        assert_eq!(parse_pmset_batt(""), None);
        assert_eq!(parse_pmset_batt("x 250%; discharging"), None);
    }

    #[test]
    fn pmset_therm_fixtures() {
        let limited = "Note: No thermal warning level has been recorded\nCPU_Scheduler_Limit = 100\nCPU_Available_CPUs = 8\nCPU_Speed_Limit = 70\n";
        assert_eq!(parse_pmset_therm(limited), Some(Thermal::Serious));
        let quiet = "Note: No thermal warning level has been recorded\nNote: No performance warning level has been recorded\n";
        assert_eq!(parse_pmset_therm(quiet), Some(Thermal::Nominal));
        for (limit, want) in [
            (100, Thermal::Nominal),
            (85, Thermal::Fair),
            (80, Thermal::Fair),
            (50, Thermal::Serious),
            (49, Thermal::Critical),
        ] {
            assert_eq!(
                parse_pmset_therm(&format!("CPU_Speed_Limit = {limit}\n")),
                Some(want)
            );
        }
        assert_eq!(parse_pmset_therm(""), None);
        assert_eq!(parse_pmset_therm("garbage"), None);
        assert_eq!(parse_pmset_therm("CPU_Speed_Limit = abc"), None);
    }

    #[test]
    fn nvidia_smi_csv() {
        let g = parse_nvidia_smi("NVIDIA GeForce RTX 4090, 24564, 23000\n").unwrap();
        assert_eq!(
            (g.name.as_str(), g.vram_total_mb, g.vram_free_mb),
            ("NVIDIA GeForce RTX 4090", 24564, Some(23000))
        );
        assert!(!g.unified);
        assert_eq!(parse_nvidia_smi(""), None);
        assert_eq!(parse_nvidia_smi("only,two"), None);
        assert_eq!(parse_nvidia_smi("gpu, notanumber, 1"), None);
    }

    #[test]
    fn sysfs_and_windows_values() {
        assert_eq!(
            parse_sysfs_battery("42\n", "Discharging\n"),
            Some(Battery {
                percent: 42,
                charging: false
            })
        );
        assert_eq!(
            parse_sysfs_battery("90", "Charging"),
            Some(Battery {
                percent: 90,
                charging: true
            })
        );
        assert_eq!(parse_sysfs_battery("", "Charging"), None);
        assert_eq!(parse_sysfs_battery("50", "weird"), None);
        assert_eq!(
            thermal_from_millidegrees(&[40_000, 69_999]),
            Some(Thermal::Nominal)
        );
        assert_eq!(
            thermal_from_millidegrees(&[40_000, 70_000]),
            Some(Thermal::Fair)
        );
        assert_eq!(thermal_from_millidegrees(&[85_000]), Some(Thermal::Serious));
        assert_eq!(
            thermal_from_millidegrees(&[95_000]),
            Some(Thermal::Critical)
        );
        assert_eq!(thermal_from_millidegrees(&[]), None);
        assert_eq!(
            parse_windows_battery("77,1\n"),
            Some(Battery {
                percent: 77,
                charging: false
            })
        );
        assert_eq!(
            parse_windows_battery("77,2"),
            Some(Battery {
                percent: 77,
                charging: true
            })
        );
        assert_eq!(parse_windows_battery(""), None);
        assert_eq!(parse_windows_battery("x,y"), None);
    }

    #[test]
    fn missing_command_is_none_and_system_probe_reports_ram() {
        assert_eq!(run("anvil-no-such-command-xyz", &[]), None);
        let snap = SystemProbe.snapshot();
        assert!(snap.ram_total_mb.is_some_and(|m| m > 0));
    }

    #[test]
    fn fake_probe_returns_what_it_was_given() {
        let snap = DeviceSnapshot {
            ram_total_mb: Some(1),
            ..Default::default()
        };
        let p = FakeProbe::new(snap.clone());
        assert_eq!(p.snapshot(), snap);
    }
}
