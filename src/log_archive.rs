use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_ARCHIVES: usize = 64;

pub fn archive_latest(logs: &Path) -> io::Result<()> {
    let latest = logs.join("latest.log");
    let metadata = match fs::metadata(&latest) {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => metadata,
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let date = civil_date(metadata.modified().unwrap_or_else(|_| SystemTime::now()));
    let target = (1..)
        .map(|index| logs.join(format!("{date}-{index}.log.gz")))
        .find(|path| !path.exists())
        .ok_or_else(|| io::Error::other("no free log archive name"))?;
    let partial = target.with_extension("gz.partial");
    {
        let mut source = BufReader::new(File::open(&latest)?);
        let output = BufWriter::new(File::create(&partial)?);
        let mut encoder = flate2::write::GzEncoder::new(output, flate2::Compression::default());
        io::copy(&mut source, &mut encoder)?;
        encoder
            .finish()?
            .into_inner()
            .map_err(|error| error.into_error())?
            .sync_all()?;
    }
    fs::rename(&partial, &target)?;
    fs::remove_file(&latest)?;
    prune(logs)
}

fn prune(logs: &Path) -> io::Result<()> {
    let mut archives: Vec<(SystemTime, PathBuf)> = fs::read_dir(logs)?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".log.gz"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    if archives.len() <= MAX_ARCHIVES {
        return Ok(());
    }
    archives.sort();
    for (_, path) in &archives[..archives.len() - MAX_ARCHIVES] {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn civil_date(time: SystemTime) -> String {
    let days = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn civil_dates_match_known_days() {
        assert_eq!(civil_date(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            civil_date(UNIX_EPOCH + Duration::from_secs(1_709_164_800)),
            "2024-02-29"
        );
        assert_eq!(
            civil_date(UNIX_EPOCH + Duration::from_secs(1_798_675_200)),
            "2026-12-31"
        );
    }

    #[test]
    fn previous_log_is_compressed_and_removed() {
        let directory = tempfile::tempdir().unwrap();
        File::create(directory.path().join("latest.log"))
            .unwrap()
            .write_all(b"first run\n")
            .unwrap();
        archive_latest(directory.path()).unwrap();
        assert!(!directory.path().join("latest.log").exists());
        let archives: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(archives.len(), 1);
        let mut text = String::new();
        flate2::read::GzDecoder::new(File::open(&archives[0]).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "first run\n");
        archive_latest(directory.path()).unwrap();
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
