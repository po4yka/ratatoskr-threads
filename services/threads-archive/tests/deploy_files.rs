//! The shipped systemd unit agrees with the example configuration and with the paths and groups of
//! the host. The unit runs on the host and never in CI, so the test reads it as text.

#![allow(clippy::expect_used, reason = "assertions in a test binary")]

/// A file of `deploy/systemd`.
fn deploy_file(name: &str) -> String {
    shipped(&format!("deploy/systemd/{name}"))
}

/// A file of the repository.
fn shipped(path: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    std::fs::read_to_string(&path).expect("the deploy file ships")
}

/// Every value that `text` gives to `key`, split at white space.
fn values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))
        .flat_map(str::split_whitespace)
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_unit_runs_the_binary_with_the_shipped_configuration() {
    let unit = deploy_file("ratatoskr-threads.service");
    let example = deploy_file("threads.conf.example");

    assert_eq!(values(&unit, "User"), ["ratatoskr-threads"]);
    assert_eq!(values(&unit, "Group"), ["ratatoskr-threads"]);
    assert_eq!(values(&unit, "SupplementaryGroups"), ["ratatoskr"]);
    assert_eq!(
        values(&unit, "EnvironmentFile"),
        ["/etc/ratatoskr/threads.conf"]
    );
    let binary = format!("/usr/local/bin/{}", "ratatoskr-threads-archive");
    assert_eq!(values(&unit, "ExecStart"), [binary.as_str()]);
    assert_eq!(
        values(&unit, "ExecStartPre"),
        [binary.as_str(), "check-config"]
    );
    let root = values(&example, "RATATOSKR__STORAGE__RAW_OBJECT_ROOT").concat();
    assert_eq!(
        values(&unit, "ReadWritePaths"),
        [format!("-{root}")],
        "the service writes only its raw evidence"
    );
    assert_eq!(
        values(&unit, "ReadOnlyPaths"),
        values(&example, "RATATOSKR__BUS__NKEY_SEED_PATH")
    );
    assert_eq!(values(&unit, "PartOf"), ["ratatoskr.target"]);
    assert_eq!(values(&unit, "WantedBy"), ["ratatoskr.target"]);
}

#[test]
fn the_shipped_user_is_the_one_of_the_unit() {
    let entries = shipped("deploy/sysusers.d/ratatoskr-threads.conf");
    let users: Vec<Vec<&str>> = entries
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| line.split_whitespace().take(3).collect())
        .collect();
    // `u` also creates the group of the same name. `-` leaves the number to the host.
    let user = values(&deploy_file("ratatoskr-threads.service"), "User").concat();
    assert_eq!(users, [["u", user.as_str(), "-"]]);
}

#[test]
fn systemd_waits_longer_than_the_service_drains() {
    let unit = deploy_file("ratatoskr-threads.service");
    let config = ratatoskr_threads_archive::Config::from_environment([(
        "RATATOSKR__BUS__URL",
        "nats://127.0.0.1:4222",
    )])
    .expect("the defaults are valid");
    let bound: u64 = values(&unit, "TimeoutStopSec")
        .concat()
        .trim_end_matches('s')
        .parse()
        .expect("a number of seconds");
    assert!(bound * 1_000 > config.limits.shutdown_timeout_ms);
    assert_eq!(values(&unit, "KillSignal"), ["SIGTERM"]);
    assert_eq!(values(&unit, "Restart"), ["always"]);
}
