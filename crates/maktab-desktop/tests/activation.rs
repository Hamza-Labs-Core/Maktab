use maktab_desktop::activation::*;
use std::{ffi::OsString, fs};
fn args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}
#[test]
fn no_implicit_export() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ["first file", "--edit"].map(|s| dir.path().join(s).into_os_string());
    for path in &paths {
        fs::write(path, b"unchanged").unwrap();
    }
    assert!(parse(&paths).is_err());
    assert!(parse(&args(&["maktab://auth/callback?code=canary"])).is_err());
    assert!(parse(&["--open-one".into(), paths[0].clone(), paths[1].clone()]).is_err());
    let grants = selection(paths.clone()).unwrap();
    assert_eq!(grants.len(), 2);
    for (grant, path) in grants.iter().zip(paths) {
        assert_eq!(grant.read(9).unwrap(), b"unchanged");
        assert!(grant.read(8).is_err());
        assert_eq!(fs::read(path).unwrap(), b"unchanged");
    }
    assert!(matches!(
        parse(&args(&["--open-one", "--edit"])),
        Ok(Command::OpenOne(_))
    ));
    assert!(matches!(parse(&[]), Ok(Command::Default)));
}
#[test]
fn exclusive_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("source");
    fs::write(&input, b"source").unwrap();
    let out = dir.path().join("new.png");
    let mut argv = args(&["snapshot", "--input", "x", "--output", "y", "--dark"]);
    argv[2] = input.clone().into_os_string();
    argv[4] = out.clone().into_os_string();
    let Command::Snapshot(job) = parse(&argv).unwrap() else {
        panic!()
    };
    fs::hard_link(&input, &out).unwrap();
    assert!(job.create_output().is_err());
    fs::remove_file(&out).unwrap();
    let _file = job.create_output().unwrap();
    assert!(job.create_output().is_err());
    assert_eq!(fs::read(input).unwrap(), b"source");
    assert!(!format!("{job:?}").contains("source"));
}
#[cfg(unix)]
#[test]
fn native_bytes_survive() {
    use std::os::unix::ffi::OsStringExt;
    let path = OsString::from_vec(vec![255]);
    let Command::OpenOne(grant) = parse(std::slice::from_ref(&path)).unwrap() else {
        panic!()
    };
    assert_eq!(grant.path().as_os_str(), path);
}

#[test]
fn rollback_requires_compatible_reader_and_verified_backup() {
    use maktab_desktop::activation::Upgrade;
    let mut plan = Upgrade {
        verified_identity: true,
        verified_manifest: true,
        readable_schema: 2..=4,
        worker_stopped: true,
        backup_verified: true,
        recovery_tested: true,
    };
    assert!(plan.compatible(4));
    assert!(!plan.compatible(5));
    plan.verified_manifest = false;
    assert!(!plan.compatible(4));
    plan.verified_manifest = true;
    plan.backup_verified = false;
    assert!(!plan.compatible(4));
}
