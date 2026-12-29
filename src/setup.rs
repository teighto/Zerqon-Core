use std::{
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
};

mod bundle;
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/bundle.rs"));
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn extract(directory: &Path) -> io::Result<usize> {
    bundle::extract(directory, embedded::FILES)
}

pub fn licenses(output: &mut impl Write) -> io::Result<()> {
    bundle::licenses(embedded::FILES, output)
}

fn ask(question: &str, default: &str) -> io::Result<String> {
    print!("{question} [{default}]: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let answer = line.trim();
    Ok(if answer.is_empty() {
        default.to_owned()
    } else {
        answer.to_owned()
    })
}

fn yes(answer: &str) -> bool {
    matches!(
        answer.to_lowercase().as_str(),
        "y" | "yes" | "д" | "да" | "true" | "1"
    )
}

pub fn accept_eula(directory: &Path) -> io::Result<bool> {
    println!("Minecraft EULA: https://aka.ms/MinecraftEULA");
    if !yes(&ask(
        "Do you accept the EULA? / Вы принимаете EULA? (yes/no)",
        "no",
    )?) {
        return Ok(false);
    }
    fs::write(
        directory.join("eula.txt"),
        "# Read https://aka.ms/MinecraftEULA before accepting.\neula=true\n",
    )?;
    Ok(true)
}

pub fn pause_on_exit() {
    if cfg!(windows) && interactive() {
        print!("Press Enter to close / Нажмите Enter, чтобы закрыть");
        let _ = io::stdout().flush();
        let _ = io::stdin().lock().read_line(&mut String::new());
    }
}

pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefixes_are_removed() {
        assert_eq!(
            plain_path(Path::new(r"\\?\C:\Users\a b\srv")),
            PathBuf::from(r"C:\Users\a b\srv")
        );
        assert_eq!(
            plain_path(Path::new(r"\\?\UNC\host\share\srv")),
            PathBuf::from(r"\\host\share\srv")
        );
        assert_eq!(plain_path(Path::new("srv")), PathBuf::from("srv"));
    }

    #[test]
    fn answers_accept_english_and_russian() {
        for answer in ["y", "Yes", "да", "Д"] {
            assert!(yes(answer), "{answer}");
        }
        for answer in ["n", "no", "нет", ""] {
            assert!(!yes(answer), "{answer}");
        }
    }

    #[test]
    fn unbundled_builds_extract_nothing() {
        let directory = tempfile::tempdir().unwrap();
        if embedded::FILES.is_empty() {
            assert_eq!(extract(directory.path()).unwrap(), 0);
            assert!(!directory.path().join("libraries/.zerqon-bundle").exists());
        }
    }
}
