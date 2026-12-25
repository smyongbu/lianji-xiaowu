fn main() -> std::io::Result<()> {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        use std::{env, fs, path::PathBuf};
        println!("cargo:rerun-if-changed=tap");
        let output = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        let dir = output
            .ancestors()
            .find(|p| p.file_name().is_some_and(|s| s == "build"))
            .and_then(|p| p.parent())
            .expect("Cargo profile directory")
            .join("tap");
        fs::create_dir_all(&dir)?;
        for entry in fs::read_dir("tap")? {
            let item = entry?;
            if item.file_type()?.is_file() {
                fs::copy(item.path(), dir.join(item.file_name()))?;
            }
        }
        // Some MinGW GCC builds inject default-manifest.o even for programs
        // with a manifest. Use the Tauri manifest (Common Controls v6) once.
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
            let compiler = env::var_os("RUSTC_LINKER").unwrap_or_else(|| "gcc".into());
            if let Ok(specs) = std::process::Command::new(compiler)
                .arg("-dumpspecs")
                .output()
            {
                let specs = String::from_utf8_lossy(&specs.stdout);
                if let Some(line) = specs.lines().skip_while(|s| *s != "*endfile:").nth(1) {
                    let default = "%:if-exists(default-manifest.o%s)";
                    if line.contains(default) {
                        let custom = output.join("tauri.specs");
                        fs::write(
                            &custom,
                            format!("*endfile:\n{}\n\n", line.replace(default, "")),
                        )?;
                        println!("cargo:rustc-link-arg=-specs={}", custom.display());
                    }
                }
            }
        }
        tauri_build::build();
    }
    Ok(())
}
