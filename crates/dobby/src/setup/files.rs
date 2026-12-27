//! Writes settings and secrets. A file is whole or not there, and only its owner can read it.

use dobby_core::{Error, ErrorKind, ExposeSecret, Result, SecretString};
use std::{
    fs::{self, DirBuilder, File},
    io::Write,
    path::Path,
};

/// One value in `dobby.toml`: its section, its name and the value, or `None` to remove it.
pub type SettingEdit<'a> = (&'a str, &'a str, Option<&'a str>);

pub fn write_secret(file: &Path, secret: &SecretString) -> Result<()> {
    write_private(file, secret.expose_secret().as_bytes())
}

/// Changes these values and keeps every other one. Comments are lost.
pub fn edit_settings(file: &Path, edits: &[SettingEdit<'_>]) -> Result<()> {
    let failed = || Error::internal("changing the settings file");
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(failed().caused_by(error)),
    };
    // The parser's error quotes the file, so it is not kept.
    let mut settings: toml::Table = text.parse().map_err(|_| failed())?;
    for (section, name, value) in edits {
        let section = settings
            .entry(*section)
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .ok_or_else(failed)?;
        match value {
            Some(value) => section.insert((*name).to_owned(), (*value).into()),
            None => section.remove(*name),
        };
    }
    let text = toml::to_string(&settings).map_err(|_| failed())?;
    write_private(file, text.as_bytes())
}

/// Written beside the file and renamed, so that a power cut leaves the old one or the new one.
fn write_private(file: &Path, bytes: &[u8]) -> Result<()> {
    let failed = |error: std::io::Error| {
        Error::new(ErrorKind::Internal, "writing a file in the data folder")
            .told("Dobby can't write to its data folder. Check who owns it, and that the disk isn't full.")
            .caused_by(error)
    };
    let folder = file.parent().unwrap_or(Path::new("."));
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder).map_err(failed)?;

    let mut new = file.as_os_str().to_owned();
    new.push(".new");
    let new = Path::new(&new);
    match fs::remove_file(new) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    let mut options = File::options();
    // Never through a link or into a file that someone else can read.
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut writer = options.open(new).map_err(failed)?;
    writer.write_all(bytes).and_then(|()| writer.sync_all()).map_err(failed)?;
    drop(writer);
    fs::rename(new, file).map_err(failed)?;
    #[cfg(unix)]
    File::open(folder).and_then(|folder| folder.sync_all()).map_err(failed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_what_was_not_changed() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("dobby.toml");
        fs::write(
            &file,
            "data_dir = '/data'\n[model]\nname = 'old'\nbase_url = 'https://a.example'\n",
        )
        .unwrap();
        let edits =
            [("model", "name", Some("new \"one\"")), ("site", "url", Some("https://b.example"))];
        edit_settings(&file, &edits).unwrap();
        edit_settings(&file, &[("model", "base_url", None)]).unwrap();
        let settings: toml::Table = fs::read_to_string(&file).unwrap().parse().unwrap();
        assert_eq!(settings["data_dir"].as_str(), Some("/data"));
        assert_eq!(settings["model"]["name"].as_str(), Some("new \"one\""));
        assert_eq!(settings["site"]["url"].as_str(), Some("https://b.example"));
        assert!(settings["model"].get("base_url").is_none());

        fs::write(&file, "[model\nsynthetic-secret").unwrap();
        let error = edit_settings(&file, &edits).unwrap_err();
        assert!(!format!("{error} {}", error.user_text()).contains("synthetic"));
        assert!(fs::read_to_string(&file).unwrap().contains("synthetic"), "it stays as it was");
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_is_its_owners_alone_even_when_the_old_file_was_not() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("secrets/token");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        write_secret(&file, &SecretString::from("synthetic-1")).unwrap();
        assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));

        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let elsewhere = folder.path().join("elsewhere");
        symlink(&elsewhere, folder.path().join("secrets/token.new")).unwrap();
        write_secret(&file, &SecretString::from("synthetic-2")).unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(fs::read_to_string(&file).unwrap(), "synthetic-2");
        assert!(!elsewhere.exists(), "it follows no link");
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }
}
