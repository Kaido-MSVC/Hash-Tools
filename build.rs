use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=translations");
    let config = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None)
        .with_style("fluent".into())
        .embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/main.slint", config)?;
    compile_windows_icon()?;
    Ok(())
}

fn compile_windows_icon() -> io::Result<()> {
    println!("cargo:rerun-if-changed=assets/hash-tools.rc");
    println!("cargo:rerun-if-changed=assets/hash-tools.ico");
    for name in [
        "RC",
        "WindowsSdkVerBinPath",
        "WindowsSdkDir",
        "ProgramFiles(x86)",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"))
        .join("hash-tools-icon.res");
    let compiler = windows_resource_compiler();
    let version = env!("CARGO_PKG_VERSION");
    let file_version = format!(
        "APP_FILE_VERSION={},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let status = Command::new(&compiler)
        .current_dir("assets")
        .arg("/nologo")
        .args([
            "/d",
            &file_version,
            "/d",
            &format!("APP_VERSION_STRING=\"{version}\""),
        ])
        .arg("/fo")
        .arg(&output)
        .arg("hash-tools.rc")
        .status()
        .map_err(|error| {
            io::Error::other(format!(
                "cannot run {}: {error}; install Windows SDK or set RC",
                compiler.display()
            ))
        })?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "Windows resource compilation failed: {status}"
        )));
    }
    println!("cargo:rustc-link-arg-bins={}", output.display());
    Ok(())
}

fn windows_resource_compiler() -> PathBuf {
    if let Some(explicit) = env::var_os("RC") {
        return explicit.into();
    }
    if let Some(bin) = env::var_os("WindowsSdkVerBinPath") {
        let compiler = PathBuf::from(bin).join("x64").join("rc.exe");
        if compiler.is_file() {
            return compiler;
        }
    }
    let root = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)")
            .map(|dir| PathBuf::from(dir).join("Windows Kits").join("10"))
    });
    root.and_then(|root| fs::read_dir(root.join("bin")).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let version: Vec<u32> = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            let compiler = entry.path().join("x64").join("rc.exe");
            compiler.is_file().then_some((version, compiler))
        })
        .max_by(|left, right| left.0.cmp(&right.0))
        .map_or_else(|| PathBuf::from("rc.exe"), |(_, path)| path)
}
