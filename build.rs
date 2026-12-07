use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn collect(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, files);
        } else if path.is_file() {
            files.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=ZERQON_BUNDLE_DIR");
    let output = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("bundle.rs");
    let mut code = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    let mut fingerprint: u64 = 0xcbf2_9ce4_8422_2325;
    if let Ok(root) = env::var("ZERQON_BUNDLE_DIR") {
        let root = PathBuf::from(root);
        println!("cargo:rerun-if-changed={}", root.display());
        let mut files = Vec::new();
        collect(&root, &mut files);
        files.sort();
        for file in files {
            println!("cargo:rerun-if-changed={}", file.display());
            let relative = file
                .strip_prefix(&root)
                .expect("bundle file inside its root")
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&file).expect("readable bundle file");
            for byte in relative.bytes().chain(bytes.iter().copied()) {
                fingerprint ^= u64::from(byte);
                fingerprint = fingerprint.wrapping_mul(0x0100_0000_01b3);
            }
            let absolute = fs::canonicalize(&file).expect("canonical bundle path");
            code.push_str(&format!(
                "    ({relative:?}, include_bytes!({:?})),\n",
                absolute.to_string_lossy()
            ));
        }
    }
    code.push_str("];\n");
    code.push_str(&format!(
        "pub const FINGERPRINT: &str = \"{fingerprint:016x}\";\n"
    ));
    fs::write(output, code).expect("write bundle index");
}
