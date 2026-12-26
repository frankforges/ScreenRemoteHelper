fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let res = out.join("icon.res");
    let rc = std::env::var("RC").unwrap_or_else(|_| "rc.exe".into());
    assert!(std::process::Command::new(rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg("icon.rc")
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-link-arg={}", res.display());
    println!("cargo:rerun-if-changed=screen.ico");
}
