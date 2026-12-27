use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets");
    let out = env::var_os("OUT_DIR").expect("Cargo output");
    let mut sources = vec![];
    for dir in ["assets", "assets/icons"] {
        for file in fs::read_dir(dir).expect("read artwork") {
            let path = file.expect("asset entry").path();
            if path.extension().is_some_and(|ext| ext == "svg") {
                let key = path
                    .strip_prefix("assets")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                sources.push(format!(r#"("{key}", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/{key}")) as &[u8]),"#));
            }
        }
    }
    // Package a downsampled copy of the same PNG used by the OS and extension.
    sources.push(r#"("app.png", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/app.png")) as &[u8]),"#.into());
    sources.push(r#"("falcon.png", include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/falcon.png")) as &[u8]),"#.into());
    sources.sort();
    fs::write(
        Path::new(&out).join("assets.rs"),
        format!("&[{}]", sources.join("\n")),
    )
    .expect("embed artwork");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/app.ico")
        .set("ProductName", "Peregrine Falcon")
        .set("FileDescription", "Peregrine Falcon")
        .set("OriginalFilename", "Peregrine Falcon.exe")
        .set("InternalName", "peregrine-falcon")
        .compile()
        .expect("Windows resources");
}
