#![cfg(not(target_os = "android"))]
#![allow(
    dead_code,
    reason = "this test includes the build script modules directly"
)]

#[path = "../build_ios.rs"]
mod build_ios;
#[path = "../build_plan.rs"]
mod build_plan;

use std::ffi::OsString;
use std::path::PathBuf;

struct Tools {
    dir: tempfile::TempDir,
    path: OsString,
}

impl Tools {
    fn with_clang() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("clang{}", std::env::consts::EXE_SUFFIX);
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths([dir.path()]).unwrap();
        Self { dir, path }
    }

    fn clang(&self) -> String {
        let name = format!("clang{}", std::env::consts::EXE_SUFFIX);
        self.dir.path().join(name).to_str().unwrap().to_string()
    }
}

#[test]
fn ios_targets_and_static_archive_are_selected() {
    let arm = build_ios::go_target("ios", "", "aarch64").unwrap();
    assert_eq!((arm.os, arm.arch, arm.arm), ("ios", "arm64", None));
    let sim = build_ios::go_target("ios", "sim", "x86_64").unwrap();
    assert_eq!((sim.os, sim.arch, sim.arm), ("ios", "amd64", None));
    assert!(build_ios::go_target("ios", "", "arm").is_none());
    assert_eq!(build_ios::library_name("ios"), "libconcord_tsnet.a");
    assert_eq!(build_ios::buildmode(&arm), "-buildmode=c-archive");
    assert_eq!(
        build_ios::buildmode(&build_plan::go_target("macos", "", "aarch64").unwrap()),
        "-buildmode=c-shared"
    );
    assert!(!build_ios::pins(true, "ios"));
    assert!(build_ios::pins(true, "macos"));
}

#[test]
fn ios_compiler_uses_the_sdk_and_simulator_target() {
    let tools = Tools::with_clang();
    let clang = tools.clang();
    let device = build_ios::c_compiler(
        &build_ios::go_target("ios", "", "aarch64").unwrap(),
        "",
        Some("15.0"),
        "/iPhoneOS.sdk",
        Some(tools.path.as_os_str()),
    )
    .unwrap();
    assert_eq!(device.program, PathBuf::from(&clang));
    assert_eq!(
        device.command,
        format!("{clang} -target arm64-apple-ios15.0 -isysroot /iPhoneOS.sdk")
    );
    assert_eq!(
        device.link_flags.as_deref(),
        Some("-target arm64-apple-ios15.0 -isysroot /iPhoneOS.sdk")
    );
    let sim = build_ios::c_compiler(
        &build_ios::go_target("ios", "sim", "aarch64").unwrap(),
        "sim",
        Some("15.0"),
        "/iPhoneSimulator.sdk",
        Some(tools.path.as_os_str()),
    )
    .unwrap();
    assert_eq!(
        sim.command,
        format!("{clang} -target arm64-apple-ios15.0-simulator -isysroot /iPhoneSimulator.sdk")
    );
    let intel = build_ios::c_compiler(
        &build_ios::go_target("ios", "sim", "x86_64").unwrap(),
        "",
        Some("15.0"),
        "/iPhoneSimulator.sdk",
        Some(tools.path.as_os_str()),
    )
    .unwrap();
    assert!(
        intel
            .command
            .contains("-target x86_64-apple-ios15.0-simulator")
    );
}
