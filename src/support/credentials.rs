//! In production, secrets such as API keys arrive as systemd credentials: one file per secret in
//! `$CREDENTIALS_DIRECTORY`, named after its environment variable in lowercase. Reading them as
//! environment variables lets the rest of the configuration stay the same in development, where
//! the values come from `.env`.

use std::path::Path;

pub fn from_systemd() -> Vec<(String, String)> {
    std::env::var_os("CREDENTIALS_DIRECTORY")
        .map(|directory| read(Path::new(&directory)))
        .unwrap_or_default()
}

fn read(directory: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };

    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_variable_name = !name.is_empty()
                && name
                    .chars()
                    .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '_');

            if !is_variable_name {
                return None;
            }

            let value = std::fs::read_to_string(entry.path()).ok()?;

            Some((
                name.to_ascii_uppercase(),
                value.trim_end_matches(['\r', '\n']).to_owned(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_credential_file_becomes_an_environment_variable() {
        let directory = std::env::temp_dir().join(format!("liquidsrs-credentials-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("resend_api_key"), "re_123\n").unwrap();
        std::fs::write(directory.join("Not-A-Variable"), "ignored").unwrap();

        let credentials = read(&directory);
        std::fs::remove_dir_all(&directory).unwrap();

        assert_eq!(credentials, [("RESEND_API_KEY".to_owned(), "re_123".to_owned())]);
    }

    #[test]
    fn a_missing_directory_yields_nothing() {
        assert!(read(Path::new("/nonexistent/credentials")).is_empty());
    }
}
