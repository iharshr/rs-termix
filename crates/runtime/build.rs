use std::{
    env, fs,
    path::{Path, PathBuf},
};
fn main() {
    #[cfg(feature = "desktop")]
    {
        // The window tests find elements by their names, which needs debug info.
        let debug = env::var("PROFILE").is_ok_and(|p| p == "debug");
        // The Slint compiler recurses deeply, and Windows gives the main thread only 1 MiB of stack.
        let compile = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let config = slint_build::CompilerConfiguration::new().with_debug_info(debug);
                slint_build::compile_with_config("ui/app.slint", config)
                    .expect("compile the Slint desktop workspace");
            })
            .expect("start the Slint compiler thread");
        if let Err(panic) = compile.join() {
            std::panic::resume_unwind(panic);
        }
    }
    // The window is built on the main thread, which has only 1 MiB of stack on Windows.
    if env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
            _ => {}
        }
    }
    let dist = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../apps/web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    let mut entries = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let items = fs::read_dir(dir).unwrap_or_else(|e| {
            panic!(
                "Cannot read built UI directory {}: {e}. Rebuild apps/web before compiling Rust.",
                dir.display()
            )
        });
        for item in items {
            let item = item.unwrap_or_else(|e| {
                panic!(
                    "Cannot enumerate built UI assets: {e}. Rebuild apps/web before compiling Rust."
                )
            });
            let p = item.path();
            let kind = item
                .file_type()
                .unwrap_or_else(|e| panic!("Cannot inspect built UI asset {}: {e}", p.display()));
            if kind.is_symlink()
                || item.file_name().to_string_lossy().starts_with('.')
                || p.extension().is_some_and(|e| e == "map")
            {
                continue;
            }
            if kind.is_dir() {
                walk(base, &p, out)
            } else if kind.is_file() {
                out.push((
                    format!(
                        "/{}",
                        p.strip_prefix(base)
                            .unwrap()
                            .to_string_lossy()
                            .replace('\\', "/")
                    ),
                    p,
                ));
            }
        }
    }
    let built = match fs::symlink_metadata(dist.join("index.html")) {
        Ok(meta) => {
            assert!(
                meta.file_type().is_file(),
                "Built UI index.html must be a regular file, not a symlink"
            );
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!(
            "Cannot inspect built UI index.html: {e}. Rebuild apps/web before compiling Rust."
        ),
    };
    if built {
        walk(&dist, &dist, &mut entries);
    }
    entries.sort();
    let mut code = String::from(
        "pub fn asset(path:&str)->Option<(&'static [u8], &'static str, usize)>{match path {\n",
    );
    let output = PathBuf::from(env::var("OUT_DIR").unwrap());
    let embedded = output.join("embedded-assets");
    fs::create_dir_all(&embedded).unwrap();
    let mut snapshot = Vec::new();
    for (index, (name, path)) in entries.iter().enumerate() {
        let copy = embedded.join(index.to_string());
        // Stabilize bytes for rustc even if Vite replaces dist during compilation.
        let bytes = fs::read(path).unwrap_or_else(|e| {
            panic!(
                "Cannot read built UI asset {}: {e}. Do not rebuild apps/web while compiling Rust.",
                path.display()
            )
        });
        // Compact the embedded browser files at build time. The native app
        // never inflates them and the desktop download remains a single file.
        let original_len = bytes.len();
        let compressed = miniz_oxide::deflate::compress_to_vec(&bytes, 9);
        fs::write(&copy, compressed).expect("Cannot embed UI asset in Cargo OUT_DIR");
        snapshot.push((path.clone(), bytes));
        let mime = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "html" => "text/html; charset=utf-8",
            "js" => "text/javascript",
            "css" => "text/css",
            "json" => "application/json",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "ico" => "image/x-icon",
            "woff2" => "font/woff2",
            _ => "application/octet-stream",
        };
        code.push_str(&format!(
            "{name:?} => Some((include_bytes!({:?}),{mime:?},{original_len})),\n",
            copy.to_str().unwrap()
        ));
    }
    if built {
        let mut after = Vec::new();
        walk(&dist, &dist, &mut after);
        after.sort();
        assert_eq!(
            entries, after,
            "Built UI asset tree changed during compilation. Finish building apps/web, then rebuild Rust."
        );
        for (path, bytes) in &snapshot {
            assert!(
                fs::read(path).ok().as_deref() == Some(bytes.as_slice()),
                "Built UI asset changed during compilation. Finish building apps/web, then rebuild Rust."
            );
        }
        let index = &snapshot
            .iter()
            .find(|(path, _)| path == &dist.join("index.html"))
            .expect("Built UI index.html was excluded")
            .1;
        let html = std::str::from_utf8(index).expect("Built UI index.html is not UTF-8");
        for quote in ['\"', '\''] {
            for reference in html
                .split(quote)
                .filter(|part| part.starts_with("/assets/"))
            {
                let reference = reference.split(['?', '#']).next().unwrap();
                assert!(
                    entries.iter().any(|(name, _)| name == reference),
                    "Built UI index.html references a missing asset. Rebuild apps/web before compiling Rust."
                );
            }
        }
    }
    code.push_str("_=>None}}\n");
    fs::write(
        PathBuf::from(env::var("OUT_DIR").unwrap()).join("assets.rs"),
        code,
    )
    .unwrap();
}
