use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Run a single-file public codec oracle in a temporary working directory,
/// keeping the vanilla logger and generated files out of the user's server.
pub fn oracle(data: &Path, work: &Path, source: &str) -> Command {
    fn collect_jars(folder: &Path, paths: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                collect_jars(&entry.path(), paths);
            } else if entry.path().extension().is_some_and(|ext| ext == "jar") {
                paths.push(entry.path());
            }
        }
    }
    let mut jars = vec![data.join("versions/26.3/server-26.3.jar")];
    collect_jars(&data.join("libraries"), &mut jars);
    let mut command = Command::new("java");
    command
        .current_dir(work)
        .arg("--class-path")
        .arg(std::env::join_paths(jars).unwrap())
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/vanilla")
                .join(source),
        );
    command
}
