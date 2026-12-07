use std::{
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
};

mod bundle {
    include!(concat!(env!("OUT_DIR"), "/bundle.rs"));
}

const MARKER: &str = "libraries/.zerqon-bundle";

pub fn bundled() -> bool {
    !bundle::FILES.is_empty()
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn extract(directory: &Path) -> io::Result<usize> {
    if !bundled() {
        return Ok(0);
    }
    let marker = directory.join(MARKER);
    let current = format!("{} {}", env!("CARGO_PKG_VERSION"), bundle::FINGERPRINT);
    if fs::read_to_string(&marker).is_ok_and(|text| text.trim() == current) {
        return Ok(0);
    }
    let mut written = 0;
    for (name, bytes) in bundle::FILES {
        if name.split('/').any(|part| part.is_empty() || part == "..") {
            continue;
        }
        let path = directory.join(name);
        if fs::read(&path).is_ok_and(|existing| existing == *bytes) {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(directory))?;
        temporary.write_all(bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&path).map_err(|error| error.error)?;
        written += 1;
    }
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&marker, format!("{current}\n"))?;
    Ok(written)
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

pub fn first_run(directory: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    println!();
    println!("Zerqon {} — Minecraft 26.3", env!("CARGO_PKG_VERSION"));
    println!("First start / Первый запуск: {}", directory.display());
    println!();
    let properties = directory.join("server.properties");
    if yes(&ask(
        "Allow players from other computers? / Открыть доступ по сети? (yes/no)",
        "yes",
    )?) {
        crate::config::set_property(&properties, "server-ip", "")?;
    }
    let port = ask("Port / Порт", "25565")?;
    if port.parse::<u16>().is_ok() {
        crate::config::set_property(&properties, "server-port", &port)?;
    }
    if yes(&ask(
        "Allow offline (non-licensed) accounts? / Разрешить офлайн-аккаунты? (yes/no)",
        "no",
    )?) {
        crate::config::set_property(&properties, "online-mode", "false")?;
    }
    let mode = ask(
        "Default game mode / Режим игры (survival/creative)",
        "survival",
    )?;
    if matches!(mode.as_str(), "survival" | "creative") {
        crate::config::set_property(&properties, "gamemode", &mode)?;
    }
    println!();
    Ok(())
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

pub fn windows_install(
    directory: &Path,
) -> Result<Option<PathBuf>, Box<dyn std::error::Error + Send + Sync>> {
    if !cfg!(windows) || !bundled() || !interactive() {
        return Ok(None);
    }
    if directory.join("server.properties").exists() {
        return Ok(None);
    }
    let current = std::env::current_dir()?;
    let default = std::env::var_os("USERPROFILE")
        .map(|home| PathBuf::from(home).join("Zerqon"))
        .unwrap_or_else(|| current.clone());
    println!();
    println!(
        "Zerqon {} — Minecraft 26.3 server",
        env!("CARGO_PKG_VERSION")
    );
    println!("Installer / Установщик");
    println!();
    let target = PathBuf::from(
        ask(
            "Install folder / Папка установки",
            &default.to_string_lossy(),
        )?
        .trim_matches('"'),
    );
    fs::create_dir_all(&target)?;
    let target = plain_path(&std::path::absolute(&target)?);
    let executable = std::env::current_exe()?;
    let installed = target.join("zerqon.exe");
    if fs::canonicalize(&executable).ok() != fs::canonicalize(&installed).ok() {
        fs::copy(&executable, &installed)?;
    }
    if shortcut(&installed, &target) {
        println!("Desktop shortcut / Ярлык на рабочем столе: Zerqon Server");
    }
    println!("Installed to / Установлено в {}", target.display());
    Ok(Some(target))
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

fn shortcut(executable: &Path, directory: &Path) -> bool {
    let quote = |path: &Path| path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$d=[Environment]::GetFolderPath('Desktop');$s=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $d 'Zerqon Server.lnk'));$s.TargetPath='{}';$s.WorkingDirectory='{}';$s.Save()",
        quote(executable),
        quote(directory)
    );
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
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
        if !bundled() {
            assert_eq!(extract(directory.path()).unwrap(), 0);
            assert!(!directory.path().join(MARKER).exists());
        }
    }
}
