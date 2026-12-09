use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let obj = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/exported_bf_model/step.o");
    println!("cargo:rerun-if-changed={}", obj.display());
    println!("cargo:rustc-link-arg={}", obj.display());
}
