//! iOS additions to the Tailscale build plan.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::build_plan::{self, Compiler, GoTarget, Refusal, find, join_command};

pub const LIBRARY_NAME: &str = "libconcord_tsnet.a";

pub fn library_name(os: &str) -> &'static str {
    if os == "ios" {
        LIBRARY_NAME
    } else {
        build_plan::library_name(os)
    }
}

pub fn go_target(os: &str, env: &str, arch: &str) -> Option<GoTarget> {
    if os != "ios" {
        return build_plan::go_target(os, env, arch);
    }
    let arch = match arch {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return None,
    };
    Some(GoTarget {
        os: "ios",
        arch,
        arm: None,
    })
}

pub fn buildmode(target: &GoTarget) -> String {
    if target.os == "ios" {
        "-buildmode=c-archive".to_string()
    } else {
        "-buildmode=c-shared".to_string()
    }
}

pub fn pins(required: bool, os: &str) -> bool {
    os != "ios" && build_plan::pins(required, os)
}

pub fn emit_link(os: &str, out: &Path) {
    if os == "ios" {
        println!("cargo:rustc-link-search=native={}", out.display());
        println!("cargo:rustc-link-lib=static=concord_tsnet");
    }
}

pub fn watch(os: &str) {
    if os == "ios" {
        println!("cargo:rerun-if-changed=build_ios.rs");
        println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    }
}

pub fn go_environment(
    caller: impl Fn(&str) -> Option<OsString>,
    fetched: &[(&str, String)],
    target: &GoTarget,
    compiler: &Compiler,
    temporary: &Path,
) -> Vec<(String, OsString)> {
    let mut environment = build_plan::go_environment(caller, fetched, target, compiler, temporary);
    if target.os == "ios"
        && let Some(value) = env::var_os("IPHONEOS_DEPLOYMENT_TARGET")
    {
        environment.push(("IPHONEOS_DEPLOYMENT_TARGET".to_string(), value));
    }
    environment
}

pub fn compiler(target_name: &str, target: &GoTarget) -> Result<Compiler, Refusal> {
    let variable = build_plan::compiler_variable(target_name);
    let sdk = env::var("SDKROOT")
        .map_err(|_| Refusal(format!("{variable}: SDKROOT must name the iOS SDK")))?;
    let minimum = env::var("IPHONEOS_DEPLOYMENT_TARGET").ok();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    c_compiler(
        target,
        &target_env,
        minimum.as_deref(),
        &sdk,
        env::var_os("PATH").as_deref(),
    )
    .map_err(|why| Refusal(format!("{variable}: {why}")))
}

pub fn c_compiler(
    target: &GoTarget,
    target_env: &str,
    minimum: Option<&str>,
    sdk: &str,
    path: Option<&OsStr>,
) -> Result<Compiler, Refusal> {
    let version = minimum.unwrap_or("15.0");
    let arch = if target.arch == "amd64" {
        "x86_64"
    } else {
        "arm64"
    };
    let simulator = target_env == "sim" || target_env == "simulator" || target.arch == "amd64";
    let triple = if simulator {
        format!("{arch}-apple-ios{version}-simulator")
    } else {
        format!("{arch}-apple-ios{version}")
    };
    let rest = vec![
        "-target".to_string(),
        triple,
        "-isysroot".to_string(),
        sdk.to_string(),
    ];
    let link_flags = Some(join_command(&rest)?);
    let clang = find(Path::new("clang"), path)
        .ok_or_else(|| Refusal("cgo needs the C compiler clang".to_string()))?;
    let text = clang.to_str().ok_or(
        "the C compiler's path is not UTF-8, which cgo's CC cannot carry: name a program whose path is",
    )?;
    let words: Vec<String> = [text.to_string()].into_iter().chain(rest).collect();
    Ok(Compiler {
        program: clang,
        command: join_command(&words)?,
        link_flags,
    })
}
