//! OWNER: agent C. Port of `pathspec.PathSpec.from_lines("gitignore", ...)` matching.

#[derive(Debug, Clone)]
pub struct PathSpec {}

impl PathSpec {
    pub fn from_lines(lines: &[String]) -> PathSpec {
        let _ = lines;
        todo!("agent C")
    }

    /// `PathSpec.match_file(path)` with the same pathspec version the Python uses.
    pub fn match_file(&self, path: &str) -> bool {
        let _ = path;
        todo!("agent C")
    }
}
