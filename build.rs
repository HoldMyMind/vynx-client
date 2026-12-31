use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/vynx.ico");
    println!("cargo:rerun-if-changed=assets/vynx.rc");
    println!("cargo:rerun-if-changed=assets/vynx.manifest");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let res_obj = out_dir.join("vynx_icon.o");

    // Locate llvm-windres / windres via linker directory or PATH
    let windres = env::var("CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER")
        .ok()
        .and_then(|linker| {
            let p = PathBuf::from(linker);
            p.parent().map(|dir| dir.join("llvm-windres.exe"))
        })
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("llvm-windres"));

    let status = Command::new(&windres)
        .args([
            "--input",
            "assets/vynx.rc",
            "--output",
            res_obj.to_str().unwrap(),
            "--output-format=coff",
            "-F",
            "pe-x86-64",
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg={}", res_obj.display());
        }
        Ok(s) => {
            println!("cargo:warning=llvm-windres exited with status {}", s);
        }
        Err(e) => {
            println!("cargo:warning=Could not run {:?} for exe icon: {}", windres, e);
        }
    }
}
