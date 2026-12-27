// SPDX-License-Identifier: MPL-2.0
use super::*;

struct Fake {
    cpu: f64,
    reads: u64,
}
impl Probe for Fake {
    fn host(&mut self, _home: &std::path::Path) -> HostSample {
        self.reads += 1;
        HostSample { cpu_pct: Some(self.cpu), mem_used: Some(100 * self.reads), mem_limit: Some(1000), cpu_limit: Some(0.5), net_in: Some(1000 * self.reads), ..HostSample::default() }
    }
    fn process(&mut self, pid: u32) -> Option<(Option<f64>, u64, u32, u32)> {
        (pid == 7).then_some((Some(10.0), 4096, 3, 9))
    }
}

struct Src;
impl Source for Src {
    fn procs(&self) -> Vec<ProcRef> {
        vec![ProcRef { user: "sam".into(), app: "notes".into(), pid: 7, restarts: 2 }, ProcRef { user: "sam".into(), app: "gone".into(), pid: 8, restarts: 0 }]
    }
    fn people(&self) -> People {
        People { sessions: 3, active: 2, sockets: 4 }
    }
}

fn setup(name: &str) -> (crate::test_dir::TestDir, Telemetry, TelemetrySettings) {
    let d = crate::test_dir::TestDir::new(name);
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    let t = Telemetry::with_probe(paths, Box::new(Fake { cpu: 20.0, reads: 0 }));
    t.set_source(Arc::new(Src));
    t.enable(true);
    let s = t.settings();
    (d, t, s)
}

const DAY: u64 = 20_000 * SECS_PER_DAY;

#[test]
fn a_minute_rolls_up_and_one_line_is_written_when_the_next_begins() {
    let (_d, t, s) = setup("tel-rollup");
    for i in 0..3 {
        t.sample_at(DAY + i * 10, &s);
    }
    t.record_call("os_catalog", 3, None);
    t.record_call("os_catalog", 700, Some("denied"));
    t.record_route("call", 12, 100, None);
    assert!(read_range(&t.dir(), 0, u64::MAX).is_empty(), "the minute in progress is not written yet");
    t.sample_at(DAY + 61, &s);
    let lines = read_range(&t.dir(), 0, u64::MAX);
    assert_eq!(lines.len(), 1);
    let r = &lines[0];
    assert_eq!((r.t, r.samples), (DAY, 3));
    assert_eq!((r.host.cpu, r.host.mem_used, r.host.mem_limit, r.host.cpu_limit), (Some(20.0), Some(300), Some(1000), Some(0.5)));
    assert_eq!(r.host.net_in, Some(2000), "a counter is the change over the minute");
    assert_eq!((r.sessions, r.active, r.sockets), (3, 2, 4));
    assert_eq!(r.procs.len(), 1, "a process that is gone is skipped");
    assert_eq!((r.procs[0].user.as_str(), r.procs[0].app.as_str(), r.procs[0].rss, r.procs[0].restarts), ("sam", "notes", 4096, 2));
    let c = &r.calls["os_catalog"];
    assert_eq!((c.n, c.err["denied"], c.sum_ms), (2, 1, 703));
    assert_eq!(c.quantile(&s.bucket_ms, 0.5), Some(5));
    assert_eq!(c.quantile(&s.bucket_ms, 0.99), Some(1000));
    assert_eq!(r.routes["call"].bytes, 100);
}

#[test]
fn the_minute_in_progress_is_visible_live() {
    let (_d, t, s) = setup("tel-now");
    assert!(t.now().is_none());
    t.sample_at(DAY + 1, &s);
    let r = t.now().unwrap();
    assert_eq!((r.t, r.samples), (DAY, 1));
}

#[test]
fn retention_drops_old_days_then_the_oldest_over_the_cap_and_keeps_today() {
    let d = crate::test_dir::TestDir::new("tel-retain");
    let dir = d.join("telemetry");
    std::fs::create_dir_all(&dir).unwrap();
    let today = 20_000;
    for back in [20u64, 14, 13, 3, 0] {
        std::fs::write(dir.join(format!("{}.jsonl", day_name(today - back))), vec![b'x'; 1024 * 1024]).unwrap();
    }
    std::fs::write(dir.join("notes.txt"), "not ours").unwrap();
    let s = TelemetrySettings { retain_days: 14, max_mb: 2, ..TelemetrySettings::default() };
    enforce(&dir, &s, today);
    let left: Vec<u64> = day_files(&dir).iter().map(|f| today - f.0).collect();
    assert_eq!(left, vec![3, 0], "20 and 14 days old go by age, 13 goes for the 2 MB cap, today stays");
    assert!(dir.join("notes.txt").exists(), "a file that is not a day file is never touched");
    let tiny = TelemetrySettings { retain_days: 14, max_mb: 0, ..TelemetrySettings::default() };
    enforce(&dir, &tiny, today);
    assert_eq!(day_files(&dir).len(), 1, "over the cap with only today left: today is kept");
}

#[test]
fn day_names_round_trip() {
    assert_eq!(day_name(0), "1970-01-01");
    assert_eq!(day_name(19_782), "2024-02-29");
    for d in [0u64, 365, 11_016, 19_782, 20_000, 30_000] {
        assert_eq!(parse_day(&day_name(d)), Some(d));
    }
    assert_eq!(parse_day("2024-13-01"), None);
    assert_eq!(parse_day("notes"), None);
}

#[test]
fn no_path_argument_or_address_reaches_a_written_line() {
    let (_d, t, s) = setup("tel-pii");
    t.sample_at(DAY, &s);
    for bad in ["C:\\Users\\sam\\secret.txt", "/home/sam/notes.md", "files.read /etc/passwd", "10.0.0.7", "fe80::1", "a:b:c:d:e:f:1:2", "[::1]:8080", "Sam@Example.com", "GET /v1/files/a b", ""] {
        t.record_call(bad, 1, Some(bad));
        t.record_route(bad, 1, 1, Some(bad));
    }
    t.record_call("files.read", 1, Some("not_found"));
    t.sample_at(DAY + 61, &s);
    let text = std::fs::read_to_string(t.dir().join(format!("{}.jsonl", day_name(DAY / SECS_PER_DAY)))).unwrap();
    for needle in ["secret", "passwd", "10.0.0.7", "::1", "Example", "/home", "C:", "\\\\", "/v1/files", "@"] {
        assert!(!text.contains(needle), "'{needle}' reached a telemetry line: {text}");
    }
    assert!(text.contains("files.read") && text.contains("not_found"), "a safe name is kept");
    let r = &read_range(&t.dir(), 0, u64::MAX)[0];
    assert_eq!(r.calls["other"].n, 10, "every refused name counts under 'other'");
}

#[test]
fn a_minute_keeps_a_bounded_number_of_names() {
    let d = crate::test_dir::TestDir::new("tel-names");
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), r#"{"telemetry": {"maxNames": 2}}"#).unwrap();
    let t = Telemetry::with_probe(paths, Box::new(NullProbe));
    t.enable(true);
    for n in ["a", "b", "c", "d", "a"] {
        t.record_call(n, 1, None);
    }
    t.sample_at(DAY, &t.settings());
    t.flush_now();
    let r = &read_range(&t.dir(), 0, u64::MAX)[0];
    assert_eq!((r.calls["a"].n, r.calls["b"].n, r.calls["other"].n, r.calls.len()), (2, 1, 2, 3));
}

#[test]
fn off_records_nothing_and_the_setting_overrides_the_host_default() {
    let d = crate::test_dir::TestDir::new("tel-off");
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    let t = Telemetry::with_probe(paths.clone(), Box::new(NullProbe));
    t.enable(false);
    assert!(!t.is_on(), "a desktop host: off unless os.json says on");
    t.record_call("os_catalog", 1, None);
    t.sample_at(DAY, &t.settings());
    t.flush_now();
    assert!(t.now().is_some() && t.now().unwrap().calls.is_empty());
    std::fs::write(paths.os_json(), r#"{"telemetry": {"enabled": true}}"#).unwrap();
    assert!(t.settings().is_on(false), "enabled:true turns a desktop on");
    std::fs::write(paths.os_json(), r#"{"telemetry": {"enabled": false}}"#).unwrap();
    assert!(!t.settings().is_on(true), "enabled:false turns a server off");
    assert_eq!(TelemetrySettings::default().enabled, None);
    assert!(!TelemetrySettings::default().prometheus, "Prometheus is off by default");
}

#[test]
fn a_range_groups_by_hour_and_clear_deletes_the_folder() {
    let (_d, t, s) = setup("tel-range");
    for m in 0..130u64 {
        t.sample_at(DAY + m * 60, &s);
        t.record_call("os_catalog", 1, None);
    }
    t.flush_now();
    let min = t.range(DAY, DAY + 130 * 60, "minute");
    assert_eq!(min.len(), 130);
    let hours = t.range(DAY, DAY + 130 * 60, "hour");
    assert_eq!(hours.len(), 3);
    assert_eq!(hours[0].calls["os_catalog"].n, 60);
    assert_eq!(hours[0].host.cpu, Some(20.0));
    assert!(t.range(DAY + 3 * SECS_PER_HOUR, DAY + 4 * SECS_PER_HOUR, "minute").is_empty());
    assert!(t.prometheus().contains("bos_cpu_percent"));
    t.clear().unwrap();
    assert!(!t.dir().exists());
    t.clear().unwrap();
}
