// SPDX-License-Identifier: MPL-2.0
//! WEB-7: what the sampler reads from the machine. The parsers are plain functions over text (tested everywhere); the Linux
//! probe feeds them from `/proc` and the cgroup files, so a container's numbers read against its own limit. Other systems get
//! [`NullProbe`]: every field `None`, the rest of the telemetry (calls, routes, people) works the same.

use super::HostSample;

/// A source of host and per-process numbers. Stateful: a CPU percentage is the change since the previous read.
pub trait Probe: Send {
    /// The host (or container) now. `home` is the folder whose disk is measured.
    fn host(&mut self, home: &std::path::Path) -> HostSample;
    /// One process: (cpu %, rss bytes, threads, open files). `None` when it is gone or unreadable.
    fn process(&mut self, pid: u32) -> Option<(Option<f64>, u64, u32, u32)>;
}

/// Reads nothing.
pub struct NullProbe;
impl Probe for NullProbe {
    fn host(&mut self, _home: &std::path::Path) -> HostSample {
        HostSample::default()
    }
    fn process(&mut self, _pid: u32) -> Option<(Option<f64>, u64, u32, u32)> {
        None
    }
}

/// The probe of this system.
pub fn system_probe(clock_ticks: u64) -> Box<dyn Probe> {
    #[cfg(target_os = "linux")]
    {
        Box::new(linux::LinuxProbe::new(clock_ticks))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = clock_ticks;
        Box::new(NullProbe)
    }
}

/// Jiffies of the machine: (total, idle including iowait, steal) from the first line of `/proc/stat`.
pub fn parse_stat_cpu(text: &str) -> Option<(u64, u64, u64)> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let f: Vec<u64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    let field = |i: usize| f.get(i).copied().unwrap_or(0);
    let used_fields = f.len().min(super::STAT_CPU_FIELDS);
    let total: u64 = f.iter().take(used_fields).sum();
    (f.len() >= 4).then_some((total, field(3) + field(4), field(7)))
}

/// `/proc/meminfo`: (total, available, swap total, swap free) in bytes.
pub fn parse_meminfo(text: &str) -> (u64, u64, u64, u64) {
    let kb = |key: &str| -> u64 {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.trim_start_matches(':').split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(super::BYTES_PER_KB)
    };
    (kb("MemTotal"), kb("MemAvailable"), kb("SwapTotal"), kb("SwapFree"))
}

/// `/proc/loadavg`: the 1, 5 and 15 minute load.
pub fn parse_loadavg(text: &str) -> Option<[f64; 3]> {
    let mut it = text.split_whitespace().filter_map(|x| x.parse::<f64>().ok());
    Some([it.next()?, it.next()?, it.next()?])
}

/// cgroup v2 `cpu.max` (`max 100000` or `50000 100000`): the CPUs the group may use; `None` = no limit.
pub fn parse_cpu_max(text: &str) -> Option<f64> {
    let mut it = text.split_whitespace();
    let quota: f64 = it.next()?.parse().ok()?;
    let period: f64 = it.next()?.parse().ok()?;
    (period > 0.0).then_some(quota / period)
}

/// cgroup v2 `memory.max` / `memory.current`: bytes; `max` = no limit.
pub fn parse_bytes(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// `/proc/net/dev`: (received, sent) bytes of every interface but loopback.
pub fn parse_net_dev(text: &str) -> (u64, u64) {
    text.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            if name.trim() == "lo" {
                return None;
            }
            let f: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            Some((*f.first()?, *f.get(super::NET_TX_FIELD)?))
        })
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// `/proc/diskstats`: (read, written) bytes of the devices `whole_disk` accepts (a partition would count twice).
pub fn parse_diskstats(text: &str, whole_disk: impl Fn(&str) -> bool) -> (u64, u64) {
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let name = *f.get(super::DISK_NAME_FIELD)?;
            if !whole_disk(name) {
                return None;
            }
            let sectors = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0).saturating_mul(super::SECTOR_BYTES);
            Some((sectors(super::DISK_READ_FIELD), sectors(super::DISK_WRITE_FIELD)))
        })
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// `/proc/<pid>/stat`: (utime + stime jiffies, threads). The name in parentheses may hold spaces: fields count after the last `)`.
pub fn parse_pid_stat(text: &str) -> Option<(u64, u32)> {
    let rest = &text[text.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    let n = |i: usize| f.get(i).and_then(|x| x.parse::<u64>().ok());
    Some((n(super::PID_UTIME_FIELD)? + n(super::PID_UTIME_FIELD + 1)?, u32::try_from(n(super::PID_THREADS_FIELD)?).ok()?))
}

/// `/proc/<pid>/status`: `VmRSS` in bytes.
pub fn parse_vmrss(text: &str) -> Option<u64> {
    let kb: u64 = text.lines().find_map(|l| l.strip_prefix("VmRSS:")?.split_whitespace().next()?.parse().ok())?;
    Some(kb.saturating_mul(super::BYTES_PER_KB))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;
    use std::time::Instant;

    pub struct LinuxProbe {
        ticks_per_sec: f64,
        cpu: Option<(u64, u64, u64)>,
        pids: HashMap<u32, (u64, Instant)>,
    }

    impl LinuxProbe {
        pub fn new(clock_ticks: u64) -> LinuxProbe {
            LinuxProbe { ticks_per_sec: clock_ticks.max(1) as f64, cpu: None, pids: HashMap::new() }
        }
    }

    fn read(p: &str) -> Option<String> {
        std::fs::read_to_string(p).ok()
    }

    fn disk(home: &Path) -> (Option<u64>, Option<u64>) {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(home.as_os_str().as_bytes()) else { return (None, None) };
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return (None, None);
        }
        let frag = s.f_frsize as u64;
        let total = (s.f_blocks as u64).saturating_mul(frag);
        let free = (s.f_bavail as u64).saturating_mul(frag);
        (Some(total.saturating_sub(free)), Some(free))
    }

    impl Probe for LinuxProbe {
        fn host(&mut self, home: &Path) -> HostSample {
            let mut h = HostSample::default();
            if let Some(now) = read("/proc/stat").as_deref().and_then(parse_stat_cpu) {
                if let Some(before) = self.cpu {
                    let total = now.0.saturating_sub(before.0) as f64;
                    if total > 0.0 {
                        let idle = now.1.saturating_sub(before.1) as f64;
                        h.cpu_pct = Some(((total - idle) / total) * super::super::PERCENT);
                        h.steal_pct = Some((now.2.saturating_sub(before.2) as f64 / total) * super::super::PERCENT);
                    }
                }
                self.cpu = Some(now);
            }
            h.load = read("/proc/loadavg").as_deref().and_then(parse_loadavg);
            if let Some((total, avail, swap_total, swap_free)) = read("/proc/meminfo").as_deref().map(parse_meminfo) {
                h.mem_used = Some(total.saturating_sub(avail));
                h.mem_avail = Some(avail);
                h.swap_used = Some(swap_total.saturating_sub(swap_free));
            }
            // A container reads against its own limit: the group's use and ceiling replace the machine's.
            h.mem_limit = read("/sys/fs/cgroup/memory.max").as_deref().and_then(parse_bytes);
            if h.mem_limit.is_some() {
                if let Some(cur) = read("/sys/fs/cgroup/memory.current").as_deref().and_then(parse_bytes) {
                    h.mem_used = Some(cur);
                    h.mem_avail = h.mem_limit.map(|l| l.saturating_sub(cur));
                }
            }
            h.cpu_limit = read("/sys/fs/cgroup/cpu.max").as_deref().and_then(parse_cpu_max);
            let (used, free) = disk(home);
            h.disk_used = used;
            h.disk_free = free;
            if let Some(t) = read("/proc/diskstats") {
                let (r, w) = parse_diskstats(&t, |n| Path::new("/sys/block").join(n).exists());
                h.disk_read = Some(r);
                h.disk_write = Some(w);
            }
            if let Some(t) = read("/proc/net/dev") {
                let (i, o) = parse_net_dev(&t);
                h.net_in = Some(i);
                h.net_out = Some(o);
            }
            h
        }

        fn process(&mut self, pid: u32) -> Option<(Option<f64>, u64, u32, u32)> {
            let (ticks, threads) = parse_pid_stat(&read(&format!("/proc/{pid}/stat"))?)?;
            let rss = read(&format!("/proc/{pid}/status")).as_deref().and_then(parse_vmrss).unwrap_or(0);
            let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).map(|d| d.count() as u32).unwrap_or(0);
            let now = Instant::now();
            let cpu = self.pids.get(&pid).and_then(|(t0, at)| {
                let secs = now.duration_since(*at).as_secs_f64();
                (secs > 0.0).then(|| (ticks.saturating_sub(*t0) as f64 / self.ticks_per_sec) / secs * super::super::PERCENT)
            });
            self.pids.insert(pid, (ticks, now));
            Some((cpu, rss, threads, fds))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_proc_files_parse() {
        let stat = "cpu  100 0 50 800 20 0 5 10 0 0\ncpu0 1 2 3 4\n";
        assert_eq!(parse_stat_cpu(stat), Some((985, 820, 10)));
        assert_eq!(parse_stat_cpu("intr 1"), None);
        let mem = "MemTotal:       2048 kB\nMemFree: 1 kB\nMemAvailable:   1024 kB\nSwapTotal: 100 kB\nSwapFree: 40 kB\n";
        assert_eq!(parse_meminfo(mem), (2048 * 1024, 1024 * 1024, 100 * 1024, 40 * 1024));
        assert_eq!(parse_loadavg("0.50 1.25 2.00 1/200 99\n"), Some([0.5, 1.25, 2.0]));
        assert_eq!(parse_cpu_max("50000 100000\n"), Some(0.5));
        assert_eq!(parse_cpu_max("max 100000\n"), None);
        assert_eq!(parse_bytes("805306368\n"), Some(805_306_368));
        assert_eq!(parse_bytes("max\n"), None);
        let net = "Inter-|   Receive\n lo: 999 1 0 0 0 0 0 0 999 1\n eth0: 1000 5 0 0 0 0 0 0 2000 6\n";
        assert_eq!(parse_net_dev(net), (1000, 2000));
        let disks = "   8       0 sda 10 0 100 5 20 0 200 9 0 0 0\n   8       1 sda1 10 0 100 5 20 0 200 9 0 0 0\n";
        assert_eq!(parse_diskstats(disks, |n| n == "sda"), (100 * 512, 200 * 512));
    }

    #[test]
    fn a_process_name_with_spaces_and_parentheses_does_not_shift_the_fields() {
        let line = "42 (my (odd) app) S 1 42 42 0 -1 4194560 100 0 0 0 7 3 0 0 20 0 5 0 12345 1000 200 18446744073709551615";
        assert_eq!(parse_pid_stat(line), Some((10, 5)));
        assert_eq!(parse_vmrss("Name: x\nVmRSS:\t   2048 kB\n"), Some(2048 * 1024));
        assert_eq!(parse_pid_stat("garbage"), None);
    }
}
