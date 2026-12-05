pub mod app;
pub mod i18n;
pub mod icons;
pub mod view;

use std::path::PathBuf;

pub use app::App;

pub const APP_ID: &str = "glide-flash";
pub const BUS_NAME: &str = "org.glide.Flash";

/// Extracts the `--flash-worker` JSON payload if the process was launched as an elevated worker.
#[must_use]
pub fn parse_worker_arg<I>(args: I) -> Option<String>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--flash-worker" {
            return iter.next();
        }
        if let Some(rest) = arg.strip_prefix("--flash-worker=") {
            return Some(rest.to_string());
        }
    }
    None
}

/// Extracts the first non-flag image path argument from CLI arguments.
#[must_use]
pub fn parse_image_arg<I>(args: I) -> Option<PathBuf>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--flash-worker" {
            let _ = iter.next();
            continue;
        }
        if arg.starts_with('-') || arg.trim().is_empty() {
            continue;
        }
        if let Some(local) = glide_sdk::chooser::uri_path(&arg) {
            return Some(local);
        }
        return Some(PathBuf::from(arg));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_arg_parses_split_and_equals_forms() {
        let split = vec!["--flash-worker".to_string(), r#"{"mode":"Auto"}"#.to_string()];
        assert_eq!(parse_worker_arg(split), Some(r#"{"mode":"Auto"}"#.to_string()));

        let joined = vec![r#"--flash-worker={"mode":"LinuxRaw"}"#.to_string()];
        assert_eq!(parse_worker_arg(joined), Some(r#"{"mode":"LinuxRaw"}"#.to_string()));

        let none = vec!["/tmp/arch.iso".to_string()];
        assert_eq!(parse_worker_arg(none), None);
    }

    #[test]
    fn image_arg_ignores_flags_and_decodes_file_uris() {
        assert_eq!(parse_image_arg(vec!["/tmp/ubuntu.iso".to_string()]), Some(PathBuf::from("/tmp/ubuntu.iso")));
        assert_eq!(
            parse_image_arg(vec!["file:///tmp/Win11%2024H2.iso".to_string()]),
            Some(PathBuf::from("/tmp/Win11 24H2.iso"))
        );
        assert_eq!(parse_image_arg(vec!["--flash-worker".to_string(), "{}".to_string()]), None);
        assert_eq!(parse_image_arg(Vec::<String>::new()), None);
    }
}
