use std::path::{Path, PathBuf};

pub fn expand_tilde_with_home(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    if raw == "~" {
        return home.map(Path::to_path_buf);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home_dir = home?;
        return Some(if rest.is_empty() {
            home_dir.to_path_buf()
        } else {
            home_dir.join(rest)
        });
    }
    Some(PathBuf::from(raw))
}
