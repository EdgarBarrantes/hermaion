fn main() {
    println!("cargo:rerun-if-changed=lab");
    // Re-embed the UI when it is rebuilt; the folder may not exist yet.
    for p in ["ui/dist", "ui"] {
        if std::path::Path::new(p).is_dir() {
            println!("cargo:rerun-if-changed={p}");
            return;
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
