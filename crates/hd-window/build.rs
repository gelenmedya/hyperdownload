fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Keep the two programs' publisher, icon and version information together.
    let dir = std::path::Path::new("../hyperdownload");
    println!("cargo:rerun-if-changed=../hyperdownload/hyperdownload.rc");
    println!("cargo:rerun-if-changed=../hyperdownload/hyperdownload.ico");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.split('-').next().unwrap().replace('.', ",") + ",0";
    let rc = std::fs::read_to_string(dir.join("hyperdownload.rc")).unwrap()
        .replace("hyperdownload.exe", "hyperdownload-window.exe")
        .replace("0,1,0,0", &numbers).replace("0.1.0", version);
    std::fs::copy(dir.join("hyperdownload.ico"), out.join("hyperdownload.ico")).unwrap();
    let file = out.join("window.rc");
    std::fs::write(&file, rc).unwrap();
    embed_resource::compile(&file, embed_resource::NONE).manifest_optional().expect("embed window resources");
}
